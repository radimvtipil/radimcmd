/// Cross-platform clipboard wrapper backed by the native OS clipboard (`arboard`)
/// with an automatic in-memory fallback for headless/SSH terminals.
pub struct AppClipboard {
    system: Option<arboard::Clipboard>,
    fallback: String,
}

impl Default for AppClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl AppClipboard {
    pub fn new() -> Self {
        Self {
            system: arboard::Clipboard::new().ok(),
            fallback: String::new(),
        }
    }

    /// Copy `text` to the OS clipboard (and in-memory fallback).
    /// Returns `true` if copied to the OS clipboard, `false` if only the internal fallback was used.
    pub fn set_text(&mut self, text: &str) -> bool {
        self.fallback = text.to_string();
        if self.system.is_none() {
            self.system = arboard::Clipboard::new().ok();
        }
        if let Some(cb) = &mut self.system {
            return cb.set_text(text.to_owned()).is_ok();
        }
        false
    }

    /// Read text from the OS clipboard, falling back to the internal buffer if unavailable.
    pub fn get_text(&mut self) -> Option<String> {
        if self.system.is_none() {
            self.system = arboard::Clipboard::new().ok();
        }
        if let Some(cb) = &mut self.system
            && let Ok(text) = cb.get_text()
            && !text.is_empty()
        {
            return Some(text);
        }
        if !self.fallback.is_empty() {
            Some(self.fallback.clone())
        } else {
            None
        }
    }
}
