//! The identities of an add-on's place ([`crate::addon_run`]): what programs sign in there with.
//! The app lists them and turns one off. The place makes and changes them on a page of its own.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::addon;
use crate::addon_run::{long, once, short, AddOnView, Fault, Runner, ANSWER};

const MAX_IDENTITIES: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceIdentity {
    pub id: String,
    pub name: String,
    /// What it can do there.
    #[serde(default)]
    pub about: String,
    /// `false`: nothing can use it.
    pub on: bool,
    pub used_ms: Option<f64>,
}

fn ask(runner: &Runner, place: &str, mut line: Value, opens: bool) -> Result<Value, Fault> {
    line["place"] = place.into();
    let offered = |v: &AddOnView| v.has_identities(place);
    match opens {
        true => runner.ask_page(offered, line, ANSWER, &|_| {}),
        false => runner.ask(offered, line, ANSWER, &|_| {}),
    }
}

pub fn list(runner: &Runner, place: &str) -> Result<Vec<PlaceIdentity>, Fault> {
    let raw = ask(runner, place, json!({ "do": "identities" }), false)?;
    let all = raw["identities"].as_array().ok_or(Fault::Silent)?;
    let read = |i: &Value| {
        let i = PlaceIdentity::deserialize(i).ok()?;
        addon::is_id(&i.id).then(|| PlaceIdentity {
            name: short(&i.name),
            about: long(&i.about),
            used_ms: i.used_ms.filter(|t| t.is_finite() && *t > 0.0),
            ..i
        })
    };
    let all = once(all.iter().filter_map(read), |i| &i.id);
    Ok(all.take(MAX_IDENTITIES).collect())
}

/// Its access there ends at once.
pub fn turn_off(runner: &Runner, place: &str, id: &str) -> Result<(), Fault> {
    let line = json!({ "do": "identity_off", "identity": id });
    ask(runner, place, line, false).map(drop)
}

/// Open the place's page where they are made and changed.
pub fn open_page(runner: &Runner, place: &str) -> Result<(), Fault> {
    ask(runner, place, json!({ "do": "identity_page" }), true).map(drop)
}
