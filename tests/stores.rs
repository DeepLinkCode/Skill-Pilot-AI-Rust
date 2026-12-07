//! Store and service behaviour against a scratch PostgreSQL database.

use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use skillpilot::agent::Mode;
use skillpilot::aisettings::{self, ChainItem, ProviderInput};
use skillpilot::app::{self, App, demo};
use skillpilot::apperr::AppError;
use skillpilot::auth::{Identity, Store as AuthStore};
use skillpilot::config::Config;
use skillpilot::llm::{self, DynProvider, Provider, Scripted, ScriptedStep, Tuning};
use skillpilot::profile::{Input, SkillInput};
use skillpilot::roadmap::{Status, TransitionInput};
use skillpilot::skills::Level;
use skillpilot::testdb;

async fn app_with(provider: DynProvider) -> Option<(App, testdb::TestDb)> {
    let db = testdb::provision().await?;
    let g = app::reference_data(&db.pool).await.unwrap();
    let cfg = Config::load(|k| {
        (k == "SESSION_SECRET").then(|| "test-secret-test-secret-123456".to_string())
    })
    .unwrap();
    let a = App::new(cfg, db.pool.clone(), g, provider, false).unwrap();
    Some((a, db))
}

fn t(step: i64, to: Status) -> TransitionInput {
    TransitionInput {
        step_id: step,
        to,
        expected: None,
        origin: "manual".into(),
        note: String::new(),
    }
}

#[tokio::test]
async fn demo_roadmap_progress_and_replan_carry_over() {
    let Some((a, db)) = app_with(Arc::new(llm::Disabled)).await else {
        return;
    };
    let p = demo::create(&a.profiles, &a.goals).await.unwrap();
    assert!(p.is_demo);
    let an = a.roadmaps.analyze(p.id).await.unwrap();
    assert!(an.result.coverage_pct > 0 && an.result.coverage_pct < 100);

    let v1 = a.roadmaps.build(p.id, "initial").await.unwrap();
    assert_eq!(v1.version, 1);
    assert!(!v1.steps.is_empty());
    let first = v1
        .steps
        .iter()
        .find(|s| v1.prereqs_done(s))
        .unwrap()
        .clone();
    let blocked = v1.steps.iter().find(|s| !v1.prereqs_done(s));

    // Prerequisite gating, then a normal transition, then idempotence.
    if let Some(b) = blocked {
        assert!(matches!(
            a.roadmaps
                .transition(p.id, t(b.id, Status::InProgress))
                .await,
            Err(AppError::Conflict(_))
        ));
    }
    let r = a
        .roadmaps
        .transition(p.id, t(first.id, Status::Completed))
        .await
        .unwrap();
    assert!(r.changed && r.step.completed_at.is_some());
    assert!(
        !a.roadmaps
            .transition(p.id, t(first.id, Status::Completed))
            .await
            .unwrap()
            .changed
    );
    assert!(matches!(
        a.roadmaps
            .transition(p.id, t(first.id, Status::Skipped))
            .await,
        Err(AppError::Conflict(_))
    ));
    let mut stale = t(first.id, Status::InProgress);
    stale.expected = Some(Status::NotStarted);
    assert!(matches!(
        a.roadmaps.transition(p.id, stale).await,
        Err(AppError::Conflict(_))
    ));
    assert_eq!(a.roadmaps.events(p.id, 10).await.unwrap().len(), 1);

    // Accept the level, then replan: the met gap drops out and is reported as preserved history,
    // so check carry-over on a fresh version built before accepting.
    let v2 = a.roadmaps.build(p.id, "replan").await.unwrap();
    assert_eq!(v2.version, 2);
    let carried = v2
        .steps
        .iter()
        .find(|s| s.skill_id == first.skill_id)
        .unwrap();
    assert_eq!(carried.status, Status::Completed);
    assert_eq!(carried.carried_from, Some(first.id));
    assert!(v2.summary.kept.iter().any(|c| c.skill_id == first.skill_id));
    a.roadmaps.accept_level(p.id, carried.id).await.unwrap();
    let levels = a.profiles.levels(p.id).await.unwrap();
    assert!(levels[&first.skill_id] >= first.target_level);
    let v3 = a.roadmaps.build(p.id, "after accepting").await.unwrap();
    assert!(v3.steps.iter().all(|s| s.skill_id != first.skill_id));
    assert!(
        v3.summary
            .preserved
            .iter()
            .any(|c| c.skill_id == first.skill_id)
    );
    let hist = a.roadmaps.history(p.id).await.unwrap();
    assert_eq!(
        hist.iter().map(|h| h.status.as_str()).collect::<Vec<_>>(),
        ["active", "superseded", "superseded"]
    );
    db.drop_db().await;
}

#[tokio::test]
async fn ownership_is_enforced_and_goals_recalculate() {
    let Some((a, db)) = app_with(Arc::new(llm::Disabled)).await else {
        return;
    };
    let alice = demo::create(&a.profiles, &a.goals).await.unwrap();
    let bob = a
        .profiles
        .create(
            Input {
                display_name: "Bob".into(),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    let path = a.roadmaps.build(alice.id, "x").await.unwrap();
    let step = path.steps[0].id;
    assert!(matches!(
        a.roadmaps
            .transition(bob.id, t(step, Status::InProgress))
            .await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        a.roadmaps.move_step(bob.id, step, 1).await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        a.assignments.submit(bob.id, step, "code").await,
        Err(AppError::NotFound)
    ));
    let goal = a.goals.active(alice.id).await.unwrap();
    assert!(matches!(
        a.goals
            .set_requirement(bob.id, goal.id, 52, Level::EXPERT)
            .await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        a.goals.switch(bob.id, goal.id).await,
        Err(AppError::NotFound)
    ));

    // Retargeting a requirement changes the gap analysis at once and marks the roadmap stale.
    let before = a.roadmaps.analyze(alice.id).await.unwrap().result;
    a.goals
        .set_requirement(alice.id, goal.id, 52, Level::EXPERT)
        .await
        .unwrap();
    let after = a.roadmaps.analyze(alice.id).await.unwrap().result;
    assert!(after.coverage_pct < before.coverage_pct);
    assert!(a.roadmaps.stale(alice.id, &path).await.unwrap());
    assert!(matches!(
        a.goals
            .set_requirement(alice.id, goal.id, 999_999, Level::BASIC)
            .await,
        Err(AppError::Validation(_))
    ));

    // Bulk skill import is all-or-nothing.
    let bad = [
        SkillInput {
            skill_id: 52,
            proficiency: Level::BASIC,
            years: 1.0,
        },
        SkillInput {
            skill_id: 52,
            proficiency: Level(9),
            years: 1.0,
        },
    ];
    assert!(a.profiles.upsert_skills(bob.id, &bad).await.is_err());
    assert!(a.profiles.skills(bob.id).await.unwrap().is_empty());
    db.drop_db().await;
}

#[tokio::test]
async fn assignments_dedupe_heuristic_label_and_lineage() {
    let Some((a, db)) = app_with(Arc::new(llm::Disabled)).await else {
        return;
    };
    let p = demo::create(&a.profiles, &a.goals).await.unwrap();
    let path = a.roadmaps.build(p.id, "x").await.unwrap();
    let st = path.steps[0].clone();
    let text: String = st
        .assignment
        .rubric
        .iter()
        .flat_map(|c| c.keywords.clone())
        .collect::<Vec<_>>()
        .join(" ")
        + &" because explained".repeat(15);
    let ev = a.assignments.submit(p.id, st.id, &text).await.unwrap();
    assert_eq!(ev.source, "heuristic");
    assert!(ev.notice.contains("not configured"));
    assert!(ev.passed, "score {}", ev.score);
    assert!(
        a.assignments
            .submit(p.id, st.id, &text)
            .await
            .unwrap()
            .duplicate
    );
    assert!(a.assignments.has_passed(p.id, st.id).await.unwrap());
    // After a replan the pass still counts for the carried-over step.
    let v2 = a.roadmaps.build(p.id, "again").await.unwrap();
    let carried = v2.steps.iter().find(|s| s.skill_id == st.skill_id).unwrap();
    assert!(a.assignments.has_passed(p.id, carried.id).await.unwrap());
    assert!(
        a.assignments
            .latest_by_step(p.id)
            .await
            .unwrap()
            .contains_key(&carried.id)
    );
    db.drop_db().await;
}

#[tokio::test]
async fn llm_evaluation_is_validated_and_falls_back() {
    let review = r#"{"score":91,"passed":false,"strengths":["clear"],"issues":[],"recommendations":[],"next_action":"ship it"}"#;
    let p: DynProvider = Arc::new(Scripted::new(vec![
        ScriptedStep::answer(review),
        ScriptedStep::answer("not json"),
    ]));
    let Some((a, db)) = app_with(p).await else {
        return;
    };
    let u = demo::create(&a.profiles, &a.goals).await.unwrap();
    let path = a.roadmaps.build(u.id, "x").await.unwrap();
    let ev = a
        .assignments
        .submit(u.id, path.steps[0].id, "my solution one")
        .await
        .unwrap();
    assert_eq!((ev.source.as_str(), ev.passed), ("llm", true));
    assert!(ev.notice.contains("overridden"));
    let bad = a
        .assignments
        .submit(u.id, path.steps[0].id, "my solution two")
        .await
        .unwrap();
    assert_eq!(bad.source, "heuristic");
    assert!(bad.notice.contains("failed validation"));
    db.drop_db().await;
}

#[tokio::test]
async fn mentor_llm_reply_persists_and_approval_runs_once() {
    let p: DynProvider = Arc::new(Scripted::new(vec![
        ScriptedStep::tools(vec![llm::ToolCall::new(
            "1",
            "replan_learning_path",
            r#"{"reason":"new goal"}"#,
        )]),
        ScriptedStep::answer("I prepared a replan; approve it below."),
    ]));
    let Some((a, db)) = app_with(p).await else {
        return;
    };
    let u = demo::create(&a.profiles, &a.goals).await.unwrap();
    a.roadmaps.build(u.id, "x").await.unwrap();
    let r = a.mentor.respond(u.id, "replan please").await.unwrap();
    assert_eq!(r.mode, Mode::Llm);
    assert_eq!(r.actions.len(), 1);
    assert!(r.tools[0].pending);
    assert_eq!(a.roadmaps.active(u.id).await.unwrap().version, 1);

    let h = a.mentor.history(u.id, 10).await.unwrap();
    assert_eq!(h.len(), 2);
    assert_eq!(h[1].actions.len(), 1);
    assert!(h[1].trace.iter().any(|s| s.kind == "llm"));

    let act = a.mentor.decide(u.id, r.actions[0].id, true).await.unwrap();
    assert_eq!(act.status, "approved");
    assert_eq!(a.roadmaps.active(u.id).await.unwrap().version, 2);
    assert!(matches!(
        a.mentor.decide(u.id, r.actions[0].id, true).await,
        Err(AppError::Conflict(_))
    ));
    let other = a
        .profiles
        .create(
            Input {
                display_name: "Eve".into(),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    assert!(matches!(
        a.mentor.decide(other.id, r.actions[0].id, false).await,
        Err(AppError::NotFound)
    ));
    let stats = a.mentor.stats(u.id).await.unwrap();
    assert_eq!((stats.total, stats.llm), (1, 1));
    db.drop_db().await;
}

#[tokio::test]
async fn mentor_without_llm_answers_with_labelled_fallback() {
    let Some((a, db)) = app_with(Arc::new(llm::Disabled)).await else {
        return;
    };
    let u = demo::create(&a.profiles, &a.goals).await.unwrap();
    let r = a
        .mentor
        .respond(u.id, "What am I missing for my goal?")
        .await
        .unwrap();
    assert_eq!(r.mode, Mode::Fallback);
    assert!(r.notice.contains("deterministic fallback"));
    assert!(r.content.contains("coverage"));
    assert_eq!(r.tools[0].name, "analyze_skill_gaps");
    assert!(r.trace.iter().any(|s| s.kind == "fallback"));
    let r = a
        .mentor
        .respond(u.id, "generate a learning path")
        .await
        .unwrap();
    assert!(r.content.starts_with("Your roadmap is ready"));
    assert!(matches!(
        a.mentor.respond(u.id, "  ").await,
        Err(AppError::Validation(_))
    ));
    a.mentor.clear(u.id).await.unwrap();
    assert!(a.mentor.history(u.id, 10).await.unwrap().is_empty());
    db.drop_db().await;
}

#[tokio::test]
async fn sessions_flows_and_identities() {
    let Some(db) = testdb::provision().await else {
        return;
    };
    let g = app::reference_data(&db.pool).await.unwrap();
    let ps = skillpilot::profile::Store::new(db.pool.clone(), g);
    let s = AuthStore::new(db.pool.clone(), b"key-key-key-key-key".to_vec());
    let u = ps
        .create(
            Input {
                display_name: "Ada".into(),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    let (tok, _) = s
        .create_session(u.id, Duration::from_secs(3600), Duration::from_secs(7200))
        .await
        .unwrap();
    assert_eq!(
        s.session(&tok, Duration::from_secs(3600))
            .await
            .unwrap()
            .unwrap()
            .user_id,
        u.id
    );
    assert!(
        s.session("forged", Duration::from_secs(3600))
            .await
            .unwrap()
            .is_none()
    );
    let other_key = AuthStore::new(db.pool.clone(), b"another-key-entirely".to_vec());
    assert!(
        other_key
            .session(&tok, Duration::from_secs(3600))
            .await
            .unwrap()
            .is_none(),
        "hash must be keyed"
    );
    s.delete_session(&tok).await.unwrap();
    assert!(
        s.session(&tok, Duration::from_secs(3600))
            .await
            .unwrap()
            .is_none()
    );

    let f = skillpilot::auth::Flow {
        state: "st".into(),
        nonce: "n".into(),
        verifier: "v".into(),
        redirect_uri: "http://x/callback".into(),
        return_to: "//evil".into(),
    };
    s.save_flow(&f).await.unwrap();
    let got = s.take_flow("st").await.unwrap();
    assert_eq!(got.return_to, "/");
    assert!(
        matches!(s.take_flow("st").await, Err(AppError::NotFound)),
        "single use"
    );

    let id = Identity {
        issuer: "https://t/".into(),
        subject: "auth0|1".into(),
        email: "a@b.c".into(),
        email_verified: true,
        ..Default::default()
    };
    assert!(matches!(s.user_for(&id).await, Err(AppError::NotFound)));
    assert_eq!(s.link(u.id, &id).await.unwrap(), (u.id, true));
    let u2 = ps
        .create(
            Input {
                display_name: "Racer".into(),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        s.link(u2.id, &id).await.unwrap(),
        (u.id, false),
        "second link loses the race"
    );
    assert_eq!(s.identity_of(u.id).await.unwrap().email, "a@b.c");
    db.drop_db().await;
}

#[tokio::test]
async fn ai_providers_store_encrypted_keys_and_build_chain() {
    let Some(db) = testdb::provision().await else {
        return;
    };
    let env_default: DynProvider = Arc::new(llm::Disabled);
    let store = aisettings::Store::new(
        db.pool.clone(),
        b"settings-secret-settings-secret!",
        Tuning::default(),
        env_default,
        reqwest::Client::new(),
    )
    .unwrap();
    assert!(store.current().await.disabled());
    let mut input = ProviderInput {
        name: "Omni".into(),
        api: "openai".into(),
        base_url: "https://example.invalid/v1".into(),
        api_key: "sk-live-abcd1234".into(),
        clear_key: false,
    };
    input.validate(false).unwrap();
    let id = store.save_provider(0, &input).await.unwrap();
    let raw: Vec<u8> = sqlx::query_scalar("SELECT key_cipher FROM ai_providers WHERE id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(
        !raw.windows(8).any(|w| w == b"sk-live-"),
        "key must be encrypted at rest"
    );
    let rows = store.providers().await.unwrap();
    assert_eq!(
        (rows[0].key_hint.as_str(), rows[0].has_key),
        ("••••1234", true)
    );
    store
        .set_chain(&[
            ChainItem {
                provider_id: id,
                model: "m1".into(),
                ..Default::default()
            },
            ChainItem {
                provider_id: 0,
                model: "skip".into(),
                ..Default::default()
            },
        ])
        .await
        .unwrap();
    assert_eq!(store.chain().await.unwrap().len(), 1);
    assert!(store.configured().await);
    let live = store.current().await;
    assert_eq!(live.name(), "openai-compatible/m1");
    assert!(matches!(
        store
            .set_chain(&[ChainItem {
                provider_id: 9999,
                model: "x".into(),
                ..Default::default()
            }])
            .await,
        Err(AppError::Validation(_))
    ));
    store.delete_provider(id).await.unwrap();
    assert!(store.chain().await.unwrap().is_empty());
    db.drop_db().await;
}

#[tokio::test]
async fn library_guides_fall_back_and_cache() {
    let Some((a, db)) = app_with(Arc::new(llm::Disabled)).await else {
        return;
    };
    let u = demo::create(&a.profiles, &a.goals).await.unwrap();
    let path = a.roadmaps.build(u.id, "x").await.unwrap();
    let st = &path.steps[0];
    assert!(a.library.cached(u.id, st).await.unwrap().is_none());
    let g = a
        .library
        .generate(u.id, st.id, &a.roadmaps, false)
        .await
        .unwrap();
    assert_eq!(g.source, "curated");
    assert!(g.notice.contains("no AI"));
    assert!(a.library.cached(u.id, st).await.unwrap().is_some());
    let _ = Provider::name(&llm::Disabled);
    let _unused = FutureExt::boxed(async {});
    db.drop_db().await;
}
