//! Virtual registry holding the values the original installer wrote.
//!
//! Keys are matched case-insensitively and independently of the root key
//! (`HKEY_LOCAL_MACHINE` or `HKEY_CURRENT_USER`), since only the game's own
//! key is virtual. Everything else is left to the real registry.

use std::collections::BTreeMap;

/// The game's key, as found in `WMAIN.EXE` and `setup.ins`.
pub const GAME_KEY: &str =
    "Software\\LucasArts Entertainment Company LLC\\The Phantom Menace\\v1.0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// `REG_SZ`, stored without the terminating NUL.
    String(String),
    /// `REG_DWORD`.
    Dword(u32),
}

impl Value {
    pub const REG_SZ: u32 = 1;
    pub const REG_DWORD: u32 = 4;

    pub fn kind(&self) -> u32 {
        match self {
            Self::String(_) => Self::REG_SZ,
            Self::Dword(_) => Self::REG_DWORD,
        }
    }

    /// Bytes as `RegQueryValueExA` returns them (strings NUL-terminated).
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::String(s) => {
                let mut b = s.as_bytes().to_vec();
                b.push(0);
                b
            }
            Self::Dword(v) => v.to_le_bytes().to_vec(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Registry {
    /// Uppercase key path -> values in insertion order.
    keys: BTreeMap<String, Vec<(String, Value)>>,
}

impl Registry {
    /// Values the installer would have written for the virtual install.
    pub fn for_game(install_path: &str, cd_path: &str) -> Self {
        let mut registry = Self::default();
        for (name, value) in [
            ("Install Path", install_path.to_owned()),
            ("Source Path", format!("{cd_path}\\Install")),
            ("CD Path", cd_path.to_owned()),
            ("Analyze Path", install_path.to_owned()),
            // 1-based winmm joystick number. The game reads it whenever the
            // key opens; without the value it computes joystick -1 and never
            // uses a controller.
            ("JoystickID", "1".to_owned()),
        ] {
            registry.set(GAME_KEY, name, Value::String(value));
        }
        registry
    }

    pub fn set(&mut self, key: &str, name: &str, value: Value) {
        let values = self.keys.entry(normalize_key(key)).or_default();
        match values
            .iter_mut()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
        {
            Some(slot) => slot.1 = value,
            None => values.push((name.to_owned(), value)),
        }
    }

    /// Whether `key` (or a key below it) is virtual. Parents of the game key
    /// count, so `RegOpenKeyEx` on `Software\LucasArts...` works.
    pub fn has_key(&self, key: &str) -> bool {
        let k = normalize_key(key);
        if k.is_empty() {
            return false;
        }
        self.keys
            .keys()
            .any(|existing| *existing == k || existing.starts_with(&format!("{k}\\")))
    }

    pub fn get(&self, key: &str, name: &str) -> Option<&Value> {
        self.keys
            .get(&normalize_key(key))?
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    /// The `index`-th value of a key, for `RegEnumValueA`.
    pub fn value_at(&self, key: &str, index: usize) -> Option<(&str, &Value)> {
        self.keys
            .get(&normalize_key(key))?
            .get(index)
            .map(|(n, v)| (n.as_str(), v))
    }
}

/// Joins a parent key path and a sub key, normalizing separators.
pub fn join(parent: &str, sub: &str) -> String {
    let sub = sub.trim_matches('\\');
    if parent.is_empty() {
        sub.to_owned()
    } else if sub.is_empty() {
        parent.to_owned()
    } else {
        format!("{parent}\\{sub}")
    }
}

fn normalize_key(key: &str) -> String {
    key.split('\\')
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>()
        .join("\\")
        .to_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_values() {
        let r = Registry::for_game("V:\\TPM", "V:\\CD");
        let cd = r.get(GAME_KEY, "cd path").unwrap();
        assert_eq!(cd, &Value::String("V:\\CD".into()));
        assert_eq!(cd.to_bytes(), b"V:\\CD\0");
        assert_eq!(cd.kind(), Value::REG_SZ);
        assert_eq!(
            r.get(&GAME_KEY.to_ascii_lowercase(), "Install Path"),
            Some(&Value::String("V:\\TPM".into()))
        );
        assert_eq!(r.get(GAME_KEY, "missing"), None);
    }

    #[test]
    fn parent_keys_are_virtual() {
        let r = Registry::for_game("V:\\TPM", "V:\\CD");
        assert!(r.has_key("SOFTWARE\\LucasArts Entertainment Company LLC"));
        assert!(r.has_key(&format!("\\{GAME_KEY}\\")));
        assert!(!r.has_key("Software\\Microsoft"));
        assert!(!r.has_key("Software\\LucasArts"));
        assert!(!r.has_key(""));
    }

    #[test]
    fn enumerate_in_order() {
        let r = Registry::for_game("V:\\TPM", "V:\\CD");
        let names: Vec<_> = (0..)
            .map_while(|i| r.value_at(GAME_KEY, i))
            .map(|(n, _)| n.to_owned())
            .collect();
        assert_eq!(
            names,
            [
                "Install Path",
                "Source Path",
                "CD Path",
                "Analyze Path",
                "JoystickID"
            ]
        );
    }

    #[test]
    fn join_keys() {
        assert_eq!(join("", "Software\\X\\"), "Software\\X");
        assert_eq!(join("Software", "\\X"), "Software\\X");
        assert_eq!(join("Software", ""), "Software");
    }
}
