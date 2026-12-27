use leptos::prelude::*;

use crate::storage::{get_str, set_str, LANG_KEY};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn load() -> Self {
        match get_str(LANG_KEY).as_deref() {
            Some("en") => Self::En,
            Some("zh") => Self::Zh,
            _ => Self::Zh,
        }
    }

    pub fn save(self) {
        set_str(LANG_KEY, match self {
            Self::Zh => "zh",
            Self::En => "en",
        });
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Zh => Self::En,
            Self::En => Self::Zh,
        }
    }

    pub fn pick<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }
}

pub fn use_lang() -> RwSignal<Lang> {
    expect_context::<RwSignal<Lang>>()
}
