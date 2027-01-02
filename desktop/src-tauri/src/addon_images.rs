//! Whether an add-on's place ([`crate::addon_run`]) can start a sandbox from an image. The place
//! looks for itself: the app sends it the name only, never a login of this computer.

use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::addon_run::{long, AddOnView, Fault, Runner, ANSWER};

/// The longest name of an image.
const IMAGE_MAX: usize = 512;

/// What a place says of an image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceImage {
    /// It can start from it.
    pub good: bool,
    pub text: String,
    /// A login for its registry helps.
    #[serde(default)]
    pub login: bool,
}

/// An image's name as typed; `Err`: why it can't be one.
pub fn image_name(image: &str) -> Result<&str, &'static str> {
    let image = image.trim();
    if image.is_empty() {
        Err("Type an image reference")
    } else if image.len() > IMAGE_MAX {
        Err("Use a shorter image reference")
    } else if image.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Err("An image reference has no spaces")
    } else {
        Ok(image)
    }
}

pub fn check(runner: &Runner, place: &str, image: &str) -> Result<PlaceImage, Fault> {
    let image = image_name(image).map_err(|why| Fault::Refused(why.into()))?;
    let line = json!({ "do": "image_check", "place": place, "image": image });
    let offered = |v: &AddOnView| v.takes_images(place);
    let raw = runner.ask(offered, line, ANSWER, &|_| {})?;
    let said: PlaceImage = serde_json::from_value(raw).map_err(|_| Fault::Silent)?;
    Ok(PlaceImage {
        text: long(&said.text),
        ..said
    })
}
