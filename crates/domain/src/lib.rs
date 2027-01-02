#![forbid(unsafe_code)]

pub mod classifier;
pub mod model;
pub mod money;
pub mod settings;

pub use classifier::{classify_prompt, prompt_category_definitions, PROMPT_CLASSIFIER_VERSION};
pub use model::*;
pub use money::{price_buckets, price_request, PicoUsd, PICO_PER_USD};
pub use settings::{AppSettings, CloseBehavior, RefreshMode, ThemePreference};
