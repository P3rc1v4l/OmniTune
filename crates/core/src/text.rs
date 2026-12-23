//! Two language text carried through the whole pipeline (no key lookup, no missing translations).
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lang {
    #[default]
    De,
    En,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    pub de: String,
    pub en: String,
}

impl Text {
    pub fn new(de: impl Into<String>, en: impl Into<String>) -> Self {
        Self { de: de.into(), en: en.into() }
    }
    /// Same wording in both languages (names, paths, raw system messages).
    pub fn raw(s: impl Into<String>) -> Self {
        let s = s.into();
        Self { de: s.clone(), en: s }
    }
    pub fn get(&self, lang: Lang) -> &str {
        match lang {
            Lang::De => &self.de,
            Lang::En => &self.en,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.de.is_empty() && self.en.is_empty()
    }
}

/// `t!("Deutsch", "English")`, both may use format arguments captured from scope.
#[macro_export]
macro_rules! t {
    ($de:literal, $en:literal) => {
        $crate::Text::new(format!($de), format!($en))
    };
}
