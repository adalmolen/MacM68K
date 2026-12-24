//! Settings file (`macm68k.toml` in the MacM68K folder): a small subset of
//! TOML with strings, numbers and arrays of strings.

use crate::card::SIZES;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// ROM file of the Macintosh IIci.
    pub rom: String,
    /// Hard disk images; the Mac starts from the first.
    pub disks: Vec<String>,
    /// Installed memory in MB.
    pub memory_mb: u32,
    /// Screen of the video card, such as "1024x768"; empty for the built-in
    /// video of 640x480 in 256 colours.
    pub screen: String,
    /// Sound volume 0.0 - 1.0.
    pub volume: f32,
    /// Size of the window when it was last closed.
    pub window: (u32, u32),
    /// Folder where the file dialogs start.
    pub disk_dir: String,
}

/// Amounts of memory the machine can have.
pub const MEMORY: [u32; 5] = [8, 20, 32, 80, 128];

impl Default for Config {
    fn default() -> Self {
        Config {
            rom: String::new(),
            disks: vec![],
            memory_mb: 32,
            screen: String::new(),
            volume: 0.8,
            window: (960, 756),
            disk_dir: String::new(),
        }
    }
}

/// The MacM68K folder (`~/MacM68K`, or `MACM68K_HOME`).
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MACM68K_HOME") {
        return d.into();
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_else(|| ".".into());
    PathBuf::from(home).join("MacM68K")
}

/// Reads one quoted string and returns the text after it.
fn string(s: &str) -> Option<(String, &str)> {
    let mut it = s.trim_start().strip_prefix('"')?.chars();
    let mut out = String::new();
    loop {
        match it.next()? {
            '"' => return Some((out, it.as_str())),
            '\\' => out.push(it.next()?),
            c => out.push(c),
        }
    }
}

fn list(s: &str) -> Option<Vec<String>> {
    let mut rest = s.trim_start().strip_prefix('[')?;
    let mut out = vec![];
    loop {
        rest = rest.trim_start().trim_start_matches(',').trim_start();
        if rest.starts_with(']') {
            return Some(out);
        }
        let (v, r) = string(rest)?;
        out.push(v);
        rest = r;
    }
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Config {
    /// Size of the video card's picture, if the card is in use.
    pub fn card(&self) -> Option<(usize, usize)> {
        SIZES.into_iter().find(|(w, h)| self.screen == format!("{w}x{h}"))
    }

    fn set(&mut self, key: &str, v: &str) -> Option<()> {
        match key {
            "rom" => self.rom = string(v)?.0,
            "disks" => self.disks = list(v)?,
            "disk_dir" => self.disk_dir = string(v)?.0,
            "memory_mb" => self.memory_mb = v.trim().parse().ok()?,
            "screen" => {
                self.screen = string(v)?.0;
                (self.screen.is_empty() || self.card().is_some()).then_some(())?;
            }
            "volume" => self.volume = v.trim().parse::<f32>().ok()?.clamp(0.0, 1.0),
            "window_width" => self.window.0 = v.trim().parse().ok()?,
            "window_height" => self.window.1 = v.trim().parse().ok()?,
            _ => return None,
        }
        Some(())
    }

    pub fn parse(text: &str) -> (Config, Vec<String>) {
        let mut c = Config::default();
        let mut errors = vec![];
        for (n, l) in text.lines().enumerate() {
            let l = l.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            if l.split_once('=').and_then(|(k, v)| c.set(k.trim(), v)).is_none() {
                errors.push(format!("line {} is not a valid setting: {l}", n + 1));
            }
        }
        (c, errors)
    }

    pub fn to_toml(&self) -> String {
        let disks: Vec<_> = self.disks.iter().map(|d| quote(d)).collect();
        format!(
            "# MacM68K settings\n\nrom = {}\ndisks = [{}]\nmemory_mb = {}\nscreen = {}\nvolume = {}\n\
             window_width = {}\nwindow_height = {}\ndisk_dir = {}\n",
            quote(&self.rom),
            disks.join(", "),
            self.memory_mb,
            quote(&self.screen),
            self.volume,
            self.window.0,
            self.window.1,
            quote(&self.disk_dir),
        )
    }

    pub fn load(path: &Path) -> Config {
        let Ok(s) = std::fs::read_to_string(path) else {
            return Config::default();
        };
        let (c, errors) = Config::parse(&s);
        for e in errors {
            eprintln!("macm68k: {}: {e}", path.display());
        }
        c
    }

    pub fn save(&self, path: &Path) {
        if let Err(e) = std::fs::write(path, self.to_toml()) {
            eprintln!("macm68k: cannot save {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let c = Config {
            rom: "C:\\Mac\\\"x\".rom".into(),
            disks: vec!["/a b/c, d].dsk".into(), "e".into()],
            memory_mb: 8,
            screen: "1024x768".into(),
            volume: 0.5,
            window: (700, 500),
            disk_dir: "/x".into(),
        };
        assert_eq!(Config::parse(&c.to_toml()), (c, vec![]));
        assert_eq!(Config::parse("rom = 5\nx").1.len(), 2);
    }
}
