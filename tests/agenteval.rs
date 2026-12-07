//! The agent evaluation suite as integration tests: every scripted adversarial scenario against
//! a fresh database. Skips without PostgreSQL unless REQUIRE_DB=1.

use skillpilot::agenteval;

#[tokio::test]
async fn every_agenteval_scenario_passes() {
    if skillpilot::testdb::provision()
        .await
        .map(|d| tokio::spawn(d.drop_db()))
        .is_none()
    {
        return;
    }
    let results = agenteval::run_all().await.expect("run suite");
    let (text, failed) = agenteval::scorecard(&results);
    assert_eq!(failed, 0, "\n{text}");
    assert_eq!(results.len(), 18);
}
