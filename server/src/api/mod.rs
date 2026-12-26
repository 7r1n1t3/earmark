use serde::{Deserialize, Deserializer};

pub mod catalogue;
pub mod client_ip;
pub mod comments;
pub mod groups;
pub mod items;
pub mod me;
pub mod share;
pub mod stream;
pub mod uploads;

/// Tells a null apart from an absent field, with `#[serde(default)]`.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}
