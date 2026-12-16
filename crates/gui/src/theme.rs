use eframe::egui::{self, Color32, Stroke, Visuals};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeKind {
    NcBlue,
    DarkSlate,
}

impl ThemeKind {
    pub fn toggle(self) -> Self {
        match self {
            Self::NcBlue => Self::DarkSlate,
            Self::DarkSlate => Self::NcBlue,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NcBlue => "NC Blue",
            Self::DarkSlate => "Dark Slate",
        }
    }

    pub fn palette(self) -> Palette {
        match self {
            Self::NcBlue => Palette {
                window_bg: Color32::from_rgb(7, 20, 52),
                panel_bg: Color32::from_rgb(12, 34, 88),
                panel_header_active: Color32::from_rgb(0, 165, 198),
                panel_header_inactive: Color32::from_rgb(24, 50, 108),
                border_active: Color32::from_rgb(95, 224, 255),
                border_inactive: Color32::from_rgb(66, 94, 152),
                row_active_bg: Color32::from_rgb(0, 175, 204),
                row_inactive_bg: Color32::from_rgb(28, 56, 118),
                row_hover_bg: Color32::from_rgb(22, 48, 108),
                row_active_fg: Color32::BLACK,
                fg_text: Color32::from_rgb(222, 234, 248),
                fg_dir: Color32::WHITE,
                fg_symlink: Color32::from_rgb(115, 240, 255),
                fg_marked: Color32::from_rgb(255, 224, 92),
                fg_dim: Color32::from_rgb(144, 168, 210),
                fg_header: Color32::from_rgb(255, 224, 92),
                success: Color32::from_rgb(110, 235, 131),
                error: Color32::from_rgb(255, 125, 125),
            },
            Self::DarkSlate => Palette {
                window_bg: Color32::from_rgb(20, 23, 29),
                panel_bg: Color32::from_rgb(28, 32, 40),
                panel_header_active: Color32::from_rgb(56, 132, 214),
                panel_header_inactive: Color32::from_rgb(42, 47, 58),
                border_active: Color32::from_rgb(94, 168, 248),
                border_inactive: Color32::from_rgb(64, 70, 84),
                row_active_bg: Color32::from_rgb(56, 132, 214),
                row_inactive_bg: Color32::from_rgb(46, 52, 64),
                row_hover_bg: Color32::from_rgb(38, 44, 56),
                row_active_fg: Color32::WHITE,
                fg_text: Color32::from_rgb(224, 228, 236),
                fg_dir: Color32::WHITE,
                fg_symlink: Color32::from_rgb(122, 218, 240),
                fg_marked: Color32::from_rgb(255, 214, 102),
                fg_dim: Color32::from_rgb(150, 158, 174),
                fg_header: Color32::from_rgb(142, 198, 255),
                success: Color32::from_rgb(118, 226, 140),
                error: Color32::from_rgb(255, 128, 128),
            },
        }
    }

    pub fn apply(self, ctx: &egui::Context) {
        let p = self.palette();
        let mut visuals = Visuals::dark();
        visuals.panel_fill = p.window_bg;
        visuals.window_fill = p.panel_bg;
        visuals.extreme_bg_color = p.window_bg;
        visuals.window_stroke = Stroke::new(1.5, p.border_active);
        visuals.selection.bg_fill = p.row_active_bg;
        visuals.selection.stroke = Stroke::new(1.0, p.row_active_fg);
        ctx.set_visuals(visuals);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub window_bg: Color32,
    pub panel_bg: Color32,
    pub panel_header_active: Color32,
    pub panel_header_inactive: Color32,
    pub border_active: Color32,
    pub border_inactive: Color32,
    pub row_active_bg: Color32,
    pub row_inactive_bg: Color32,
    pub row_hover_bg: Color32,
    pub row_active_fg: Color32,
    pub fg_text: Color32,
    pub fg_dir: Color32,
    pub fg_symlink: Color32,
    pub fg_marked: Color32,
    pub fg_dim: Color32,
    pub fg_header: Color32,
    pub success: Color32,
    pub error: Color32,
}
