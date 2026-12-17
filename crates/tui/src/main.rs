mod app;
mod editor;
mod ui;
mod viewer;

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use radimcmd_core::EditorCommand;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::{App, StatusKind};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Some(first) = args.first() {
        match first.as_str() {
            "-h" | "--help" => {
                print_help();
                return;
            }
            "-V" | "--version" => {
                println!("radimcmd-tui {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            _ => {}
        }
    }

    let cwd = env::current_dir().unwrap_or_else(|_| radimcmd_core::home_dir());
    let left_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.clone());
    let right_dir = args
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.clone());

    let mut app = match App::new(left_dir, right_dir) {
        Ok(app) => app,
        Err(err) => {
            eprintln!("radimcmd-tui: {err}");
            std::process::exit(1);
        }
    };

    if let Err(err) = run_tui(&mut app) {
        eprintln!("radimcmd-tui error: {err}");
        std::process::exit(1);
    }
}

fn run_tui(app: &mut App) -> io::Result<()> {
    install_panic_hook();

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let run_result = event_loop(&mut terminal, app);

    restore_terminal(&mut terminal)?;
    run_result
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> io::Result<()> {
    loop {
        app.poll_task();

        if let Some(path) = app.pending_edit.take() {
            launch_external_editor(terminal, app, &path)?;
        }

        terminal.draw(|frame| ui::render(frame, app))?;

        if app.should_quit {
            break;
        }

        let poll_ms = if app.active_task.is_some() { 33 } else { 100 };
        if event::poll(Duration::from_millis(poll_ms))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    app.handle_key(key);
                }
                Event::Mouse(mouse) => {
                    app.handle_mouse(mouse);
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        }
    }
    Ok(())
}

fn launch_external_editor(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    path: &Path,
) -> io::Result<()> {
    let Some(editor) = EditorCommand::resolve() else {
        app.set_status(
            "No editor found — set $VISUAL or $EDITOR, or install nano/vim",
            StatusKind::Error,
        );
        return Ok(());
    };

    // Suspend TUI cleanly so the external editor owns the terminal.
    restore_terminal(terminal)?;

    let spawn_result = Command::new(&editor.program)
        .args(&editor.args)
        .arg(path)
        .status();

    // Always restore TUI mode even if launching the editor failed.
    enable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        EnterAlternateScreen,
        EnableMouseCapture
    )?;
    terminal.clear()?;

    let focus = path.exists().then_some(path);
    let _ = app.commander.refresh_both(focus);

    let file_label = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());

    match spawn_result {
        Ok(status) if status.success() => {
            app.set_status(
                format!("Closed editor '{}' for '{file_label}'", editor.display_name()),
                StatusKind::Success,
            );
        }
        Ok(status) => {
            app.set_status(
                format!(
                    "Editor '{}' exited with status {status}",
                    editor.display_name()
                ),
                StatusKind::Error,
            );
        }
        Err(err) => {
            app.set_status(
                format!("Failed to launch '{}': {err}", editor.display_name()),
                StatusKind::Error,
            );
        }
    }

    Ok(())
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> io::Result<()> {
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;
    Ok(())
}

fn install_panic_hook() {
    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
        original_hook(panic_info);
    }));
}

fn print_help() {
    println!(
        "radimcmd-tui {} — lightweight dual-pane file manager\n\
         \n\
         USAGE:\n\
         \tradimcmd-tui [LEFT_DIR [RIGHT_DIR]]\n\
         \n\
         SHORTCUTS:\n\
         \tTab               Switch active panel\n\
         \tUp/Down/PgUp/Dn   Move cursor\n\
         \tEnter             Open directory\n\
         \tBackspace         Go to parent directory\n\
         \tSpace / Insert    Mark/unmark item\n\
         \t/                 Quick-filter active panel\n\
         \tF1 / ?            Help\n\
         \tF2 / Shift+F6 / r Rename item\n\
         \tF3                View file (Text/Hex, search, Shift+Arr/Ctrl+C)\n\
         \tF4                Built-in Notepad editor (Ctrl+S/C/X/V/Z/F)\n\
         \tShift+F4 / n      Create & edit new file\n\
         \tCtrl+E            Open file in external $VISUAL / $EDITOR\n\
         \tF5                Copy to opposite panel\n\
         \tF6                Move to opposite panel\n\
         \tF7                Create directory\n\
         \tF8 / Delete       Delete selected item(s)\n\
         \tAlt+F5 / p        Pack to .zip or .7z (optional AES-256 password)\n\
         \tAlt+F9 / u        Unpack .zip / .7z / .rar (password & split volumes)\n\
         \tF9 / Ctrl+U       Swap panels\n\
         \tAlt+F1 / F2 / d   Switch drive / mount (Left / Right / Active)\n\
         \t. / Ctrl+H        Toggle hidden files\n\
         \ts                 Cycle sort mode\n\
         \t=                 Sync opposite panel to active directory\n\
         \t~                 Go to home directory\n\
         \tCtrl+R            Refresh both panels\n\
         \tF10 / q           Quit",
        env!("CARGO_PKG_VERSION")
    );
}
