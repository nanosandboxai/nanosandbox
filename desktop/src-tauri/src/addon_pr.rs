//! Pull requests from a sandbox in one of the add-on's places. The place
//! pushes with the login that the person gave it; nothing of this computer's
//! git is used but the name and address for a commit, which the person sees
//! and can change first.

use std::time::Duration;

use nanosb_host::gitcmd;
use nanosb_host::supervisor::nanosb_home;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::addon;
use crate::addon_form::AddOnLink;
use crate::addon_run::{long, short, AddOnAct, Fault, Runner};

/// How long a push has.
const PUSH: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 120 });
const MAX_COMMITS: usize = 100;
const MAX_BRANCH: usize = 200;
const MAX_TITLE: usize = 250;
const MAX_TEXT: usize = 60_000;

/// What a pull request for a repository in a sandbox would hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnPullRequest {
    /// Why there can be none now; `give` opens the place's page that helps.
    pub problem: Option<String>,
    pub give: Option<AddOnLink>,
    pub plan: Option<AddOnPrPlan>,
    /// Who makes the commit, as git on this computer has it.
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnPrPlan {
    pub repository: String,
    /// The branch it goes into.
    pub into: String,
    /// The person's name at the server.
    pub account: String,
    /// A name for the new branch.
    pub branch: String,
    /// What was made before: more commits go to it.
    pub before: Option<AddOnPrMade>,
    /// The place can only push. The person opens the pull request.
    pub by_hand: bool,
    /// The new commits, as many as are shown.
    pub commits: Vec<String>,
    pub more: bool,
    pub uncommitted: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnPrMade {
    pub branch: String,
    pub number: Option<u32>,
    /// The pull request, or the page where the person opens one.
    pub page: Option<String>,
}

/// The pull request of a repository in the list of changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnPrOpen {
    pub number: u32,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnPrWanted {
    pub repository: String,
    pub branch: String,
    pub title: String,
    pub text: String,
    pub draft: bool,
    /// Commit the changed files first.
    pub commit: Option<AddOnCommit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnCommit {
    pub message: String,
    pub name: String,
    pub email: String,
}

#[derive(Deserialize)]
struct RawLook {
    problem: Option<String>,
    give: Option<AddOnLink>,
}

#[derive(Deserialize)]
struct RawPlan {
    repository: String,
    into: String,
    #[serde(rename = "as")]
    account: String,
    branch: String,
    before: Option<RawMade>,
    #[serde(default)]
    by_hand: bool,
    #[serde(default)]
    commits: Vec<String>,
    #[serde(default)]
    more: bool,
    #[serde(default)]
    uncommitted: u32,
}

#[derive(Deserialize)]
struct RawMade {
    branch: String,
    number: Option<u32>,
    url: Option<String>,
    open_at: Option<String>,
}

/// A page that the app opens after a click: `https`, without a user name.
pub fn page(address: &str) -> Option<String> {
    let url = url::Url::parse(address).ok()?;
    let plain = url.username().is_empty() && url.password().is_none() && url.port().is_none();
    (url.scheme() == "https" && plain && url.host_str().is_some() && address.len() <= 2_000)
        .then(|| url.to_string())
}

fn made(raw: RawMade) -> Option<AddOnPrMade> {
    is_branch(&raw.branch).then(|| AddOnPrMade {
        page: raw.url.or(raw.open_at).as_deref().and_then(page),
        number: raw.number,
        branch: raw.branch,
    })
}

fn is_branch(name: &str) -> bool {
    name.len() <= MAX_BRANCH && gitcmd::is_branch_name(name)
}

/// The answer to a look at one.
pub fn seen(got: Value) -> serde_json::Result<AddOnPullRequest> {
    let look: RawLook = serde_json::from_value(got.clone())?;
    let mut out = AddOnPullRequest {
        problem: look.problem.as_deref().map(long),
        give: look.give.filter(|g| addon::is_id(&g.item)),
        plan: None,
        name: String::new(),
        email: String::new(),
    };
    if let Some(give) = &mut out.give {
        give.label = short(&give.label);
    }
    if out.problem.is_none() {
        let raw: RawPlan = serde_json::from_value(got)?;
        out.plan = Some(AddOnPrPlan {
            more: raw.more || raw.commits.len() > MAX_COMMITS,
            commits: raw
                .commits
                .iter()
                .take(MAX_COMMITS)
                .map(|c| long(c))
                .collect(),
            repository: long(&raw.repository),
            into: long(&raw.into),
            account: short(&raw.account),
            // One that is no branch is not proposed: the person types one.
            branch: Some(raw.branch)
                .filter(|b| is_branch(b))
                .unwrap_or_default(),
            before: raw.before.and_then(made),
            by_hand: raw.by_hand,
            uncommitted: raw.uncommitted,
        });
        out.name = said("user.name");
        out.email = said("user.email");
    }
    Ok(out)
}

/// What the person's own git settings say, or nothing.
fn said(name: &str) -> String {
    let mut git = gitcmd::as_the_user_in("git", &nanosb_home());
    let out = git.args(["config", "--global", "--get", name]).output();
    let text = out.ok().filter(|o| o.status.success()).map(|o| o.stdout);
    short(String::from_utf8_lossy(&text.unwrap_or_default()).trim())
}

impl AddOnPrWanted {
    fn check(&self) -> Result<(), &'static str> {
        let line = |text: &str, most: usize| {
            text.chars().count() <= most && !text.chars().any(char::is_control)
        };
        if !is_branch(&self.branch) {
            return Err("This is no name for a branch.");
        }
        if !line(&self.title, MAX_TITLE) {
            return Err("The title is too long, or has a line break.");
        }
        if self.text.len() > MAX_TEXT || self.text.contains('\0') {
            return Err("The description is too long.");
        }
        if let Some(c) = &self.commit {
            if c.message.trim().is_empty() || !line(&c.message, MAX_TITLE) {
                return Err("Say in one line what the changed files are.");
            }
            let who = |text: &str| {
                !text.trim().is_empty() && line(text, 200) && !text.contains(['<', '>'])
            };
            if !who(&c.name) || !who(&c.email) || !c.email.contains('@') {
                return Err("A commit needs a name and an email address.");
            }
        }
        Ok(())
    }

    /// Ask the place for it. Its answer: the branch, and the page.
    pub fn make(&self, runner: &Runner, place: &str, sandbox: &str) -> Result<AddOnPrMade, Fault> {
        self.check().map_err(|e| Fault::Refused(e.into()))?;
        let mut line = json!(self);
        line["do"] = json!("pull_request");
        line["place"] = json!(place);
        line["sandbox"] = json!(sandbox);
        let got = runner.ask(
            |view| view.allows(place, sandbox, AddOnAct::PullRequest),
            line,
            PUSH,
            &|_| {},
        )?;
        let raw: Option<RawMade> = serde_json::from_value(got).ok();
        raw.and_then(made).ok_or_else(|| {
            Fault::Unsure("The add-on's answer can't be read. Look at the repository.".into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(change: Value) -> Value {
        let mut all = json!({ "repository": "git.example.test/acme/shop", "into": "main", "as": "dana", "branch": "nanosb/one",
            "before": null, "by_hand": false, "open_at": null, "commits": ["Add a cart"], "more": false, "uncommitted": 2 });
        for (k, v) in change.as_object().unwrap() {
            all[k] = v.clone();
        }
        all
    }

    #[test]
    fn a_plan_is_cleaned() {
        let long = "x".repeat(5_000);
        let many: Vec<&str> = vec![&long; 300];
        let got = seen(plan(json!({ "commits": many, "branch": "--force" }))).unwrap();
        let got = got.plan.unwrap();
        assert_eq!((got.commits.len(), got.more), (MAX_COMMITS, true));
        assert!(got.commits[0].chars().count() <= 401 && got.branch.is_empty());

        for (address, good) in [
            ("https://git.example.test/acme/shop/pull/7", true),
            ("http://git.example.test/7", false),
            ("https://dana:pw@git.example.test/7", false),
            ("https://git.example.test:8443/7", false),
            ("javascript:alert(1)", false),
            ("file:///etc/passwd", false),
        ] {
            let before = json!({ "branch": "one", "number": 7, "url": address, "open_at": null });
            let got = seen(plan(json!({ "before": before }))).unwrap().plan;
            assert_eq!(
                got.unwrap().before.unwrap().page.is_some(),
                good,
                "{address}"
            );
        }
    }

    #[test]
    fn a_problem_has_its_way_out() {
        let give = json!({ "item": "login-0", "label": "Give login" });
        let got = seen(json!({ "problem": "It needs a login.", "give": give })).unwrap();
        assert!(got.plan.is_none() && got.name.is_empty());
        assert_eq!(got.give.unwrap().item, "login-0");
        let odd = json!({ "item": "a b\n", "label": "x" });
        let got = seen(json!({ "problem": "No.", "give": odd })).unwrap();
        assert!(got.give.is_none());
        assert!(seen(json!({})).is_err());
    }

    #[test]
    fn what_is_sent_is_checked_here_too() {
        let good = AddOnPrWanted {
            repository: "shop".into(),
            branch: "agent/one".into(),
            title: "One".into(),
            text: "Two\nlines".into(),
            draft: false,
            commit: Some(AddOnCommit {
                message: "Rest".into(),
                name: "Dana".into(),
                email: "dana@example.test".into(),
            }),
        };
        assert_eq!(good.check(), Ok(()));
        let wrong = |change: fn(&mut AddOnPrWanted)| {
            let mut one = good.clone();
            change(&mut one);
            one.check().is_err()
        };
        assert!(wrong(|w| w.branch = "a..b".into()));
        assert!(wrong(|w| w.branch = "-f".into()));
        assert!(wrong(|w| w.branch = "a".repeat(201)));
        assert!(wrong(|w| w.title = "a\nb".into()));
        assert!(wrong(|w| w.text = "x".repeat(60_001)));
        assert!(wrong(|w| w.commit.as_mut().unwrap().message = " ".into()));
        assert!(wrong(|w| w.commit.as_mut().unwrap().name = "a <b>".into()));
        assert!(wrong(|w| w.commit.as_mut().unwrap().email = "dana".into()));
    }
}
