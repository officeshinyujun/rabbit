//! Against the installed `opencode`, up to session creation: no prompt is sent
//! and no model is called. It runs with a home of its own, so the user's
//! logins, config and saved sessions are neither read nor written.
//!
//! `cargo test -p rabbit-opencode --test live -- --ignored`

mod common;

use std::path::PathBuf;

use common::{drain, until};
use rabbit_opencode::{Event, Session, SessionOptions};

#[tokio::test]
#[ignore = "needs opencode and the network (model catalog)"]
async fn creates_a_session() {
    let program = std::env::var_os("OPENCODE_BIN").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").unwrap()).join(".opencode/bin/opencode"),
        PathBuf::from,
    );
    let home = std::env::temp_dir().join(format!("rabbit-opencode-live-{}", std::process::id()));
    let work = home.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let mut options = SessionOptions::new(&work);
    options.program = program;
    options.instructions = Some("Answer briefly.".into());
    let under = |name: &str| home.join(name).to_string_lossy().into_owned();
    options.env = [
        ("HOME", under("")),
        ("XDG_DATA_HOME", under("data")),
        ("XDG_CONFIG_HOME", under("config")),
        ("XDG_STATE_HOME", under("state")),
        ("XDG_CACHE_HOME", under("cache")),
        // Only to have a provider whose models take efforts listed.
        ("ANTHROPIC_API_KEY", "not-a-real-key".into()),
        // Shows that what the adapter adds is layered onto this and accepted.
        (
            "OPENCODE_CONFIG_CONTENT",
            r#"{"model":"anthropic/claude-sonnet-5-5"}"#.into(),
        ),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into();

    let (session, mut events) = Session::spawn(options).await.unwrap();
    let seen = until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    let Some(Event::Ready {
        session_id,
        version,
        images,
        config,
    }) = seen.first()
    else {
        panic!("{seen:?}")
    };
    println!("opencode {version}, session {session_id}, images {images}");
    println!(
        "model {:?} of {}, efforts {:?}, agent {:?}",
        config.model,
        config.models.len(),
        config.efforts.iter().map(|c| &c.value).collect::<Vec<_>>(),
        config.agent,
    );
    assert!(session_id.starts_with("ses_") && *images);
    assert_eq!(config.model.as_deref(), Some("anthropic/claude-sonnet-5-5"));
    assert!(config.efforts.iter().any(|e| e.value == "high"));
    assert!(config.agents.iter().any(|a| a.value == "plan"));

    session.kill();
    let seen = drain(&mut events).await;
    assert!(matches!(seen.last(), Some(Event::Exited { .. })));
    let _ = std::fs::remove_dir_all(&home);
}
