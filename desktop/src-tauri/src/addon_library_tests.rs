use super::*;
use crate::entry_store::EntryInput;
use crate::keys::MemoryStore;
use crate::mcp_store::{McpInput, McpItemInput, McpTransportInput};
use crate::skill_store::SkillInput;

#[test]
fn a_copy_leaves_the_keys_of_a_server_here() {
    let dir = tempfile::tempdir().unwrap();
    let settings = SettingsStore::open(crate::settings_store::settings_file(dir.path()));
    let secrets = MemoryStore::default();
    let here = Here {
        settings: &settings,
        secrets: &secrets,
        home: dir.path(),
    };
    let item = |key: &str, secret| McpItemInput {
        key: key.into(),
        value: Some("s3cret".into()),
        secret,
        required: false,
        format: secret.then(|| "Bearer {}".into()),
    };
    let server = McpInput {
        id: None,
        name: "tickets".into(),
        description: "Our tickets".into(),
        transport: McpTransportInput::Http {
            url: "https://mcp.example.test/".into(),
            headers: vec![item("X-Api-Key", true), item("X-Team", false)],
        },
        default: false,
        auth: None,
    };
    let server = mcp_store::save(&settings, &secrets, server, None).unwrap();
    let mut notes = Vec::new();
    let sent = here.entry(PlaceKind::Mcp, &server.id, &mut notes).unwrap();
    let headers = sent.headers.unwrap();
    assert_eq!(headers[0].value, "Bearer ${X_API_KEY}");
    assert_eq!(headers[1].value, "s3cret", "it isn't kept as a secret here");
    assert_eq!(
        notes,
        ["tickets: its keys stay here. Add them there as secrets that set X_API_KEY."]
    );

    // A secret goes whole, because the person copies just that.
    let secret = EntryInput {
        id: None,
        name: "key".into(),
        variable: "KEY".into(),
        value: Some("v4lue".into()),
        default: false,
    };
    let none = |_: &str| Vec::new();
    let secret = entry_store::save(&settings, &secrets, StoreKind::Secret, secret, &none).unwrap();
    let sent = here.entry(PlaceKind::Secrets, &secret.id, &mut notes);
    let sent = sent.unwrap();
    assert_eq!(sent.value.as_deref(), Some("v4lue"));
    assert!(!format!("{sent:?}").contains("v4lue"), "never in a log");
    secrets
        .remove(&entry_store::secret_account(&secret.id))
        .unwrap();
    let missing = here.entry(PlaceKind::Secrets, &secret.id, &mut notes);
    assert_eq!(missing.unwrap_err().code, ApiErrorCode::Conflict);

    let skill = SkillInput {
        name: "review".into(),
        description: "Reviews".into(),
        when_to_use: "before a merge".into(),
        body: "Look twice".into(),
        ..SkillInput::default()
    };
    let skill = skill_store::save(&settings, dir.path(), skill).unwrap();
    let sent = here.entry(PlaceKind::Skills, &skill.id, &mut notes);
    let text = sent.unwrap().text.unwrap();
    assert!(text.contains("before a merge") && text.contains("Look twice"));

    let mut content: &[u8] = b"a,b";
    let given = Default::default();
    let file = artifact_store::add(
        &settings,
        dir.path(),
        "plan.csv",
        &mut content,
        given,
        false,
    );
    let sent = here.entry(PlaceKind::Artifacts, &file.unwrap().id, &mut notes);
    let sent = sent.unwrap();
    assert_eq!(sent.name.as_deref(), Some("plan.csv"));
    assert_eq!(std::fs::read(sent.file.unwrap()).unwrap(), b"a,b");
    assert!(here.entry(PlaceKind::Skills, "../x", &mut notes).is_err());

    let login = |id| here.entry(PlaceKind::Registries, id, &mut Vec::new());
    crate::registry_logins::save(dir.path(), "ghcr.io", "dana", Some("hush")).unwrap();
    let sent = login("ghcr.io").unwrap();
    assert_eq!(
        (
            sent.name.as_deref(),
            sent.username.as_deref(),
            sent.value.as_deref()
        ),
        (Some("ghcr.io"), Some("dana"), Some("hush"))
    );
    assert!(login("quay.io").is_err());
}

#[test]
fn a_variable_is_named_after_its_key() {
    assert_eq!(variable_of("X-Api-Key"), "X_API_KEY");
    assert_eq!(variable_of("9x"), "_9X");
}
