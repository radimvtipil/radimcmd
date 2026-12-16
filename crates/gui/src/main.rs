#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod overlays;
mod theme;

use std::env;
use std::path::PathBuf;

use eframe::egui;

use crate::app::GuiApp;
use crate::theme::ThemeKind;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Some(first) = args.first() {
        match first.as_str() {
            "-h" | "--help" => {
                println!(
                    "radimcmd-gui {} — lightweight Total Commander-inspired dual-pane file manager\n\
                     \n\
                     USAGE:\n\
                     \tradimcmd-gui [LEFT_DIR [RIGHT_DIR]]",
                    env!("CARGO_PKG_VERSION")
                );
                return;
            }
            "-V" | "--version" => {
                println!("radimcmd-gui {}", env!("CARGO_PKG_VERSION"));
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
    let right_dir = args.get(1).map(PathBuf::from).unwrap_or(cwd);

    let gui_app = match GuiApp::new(left_dir, right_dir) {
        Ok(app) => app,
        Err(err) => {
            eprintln!("radimcmd-gui: {err}");
            std::process::exit(1);
        }
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id("radimcmd-gui")
        .with_title("radimcmd")
        .with_inner_size([1180.0, 740.0])
        .with_min_inner_size([720.0, 440.0]);
    if let Ok(icon) =
        eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/radimcmd.png"))
    {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        "radimcmd",
        options,
        Box::new(move |cc| {
            ThemeKind::NcBlue.apply(&cc.egui_ctx);
            Ok(Box::new(gui_app))
        }),
    ) {
        eprintln!("radimcmd-gui error: {err}");
        std::process::exit(1);
    }
}
