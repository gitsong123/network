use amway_agent_mcp::jepa::{Candidate, Context, JepaConfig, JepaEngine};

#[test]
fn end_to_end_recommend_feedback_rerank() {
    let mut engine = JepaEngine::new(JepaConfig {
        latent_dim: 32,
        learning_rate: 0.15,
        ..JepaConfig::default()
    });

    let context = Context::new(
        vec!["피로".into(), "영양".into(), "예산".into()],
        vec![0.8, 0.5],
    );
    let candidates = vec![
        Candidate {
            id: "vitamin".into(),
            context: Context::from_tokens(&["비타민", "영양"]),
        },
        Candidate {
            id: "purifier".into(),
            context: Context::from_tokens(&["정수기", "필터"]),
        },
    ];

    let ranked = engine.rerank(&context, "recommend", &candidates);
    assert_eq!(ranked.len(), 2);
    assert!(ranked[0].energy <= ranked[1].energy);
    assert!(ranked[0].compatibility > 0.0 && ranked[0].compatibility <= 1.0);

    // 사용자가 비타민 후보에 만족했다는 피드백을 반복 학습.
    let actual = Context::from_tokens(&["비타민", "영양", "만족"]);
    let first = engine.feedback(&context, "recommend", &actual, 1.0);
    let mut last = first.clone();
    for _ in 0..30 {
        last = engine.feedback(&context, "recommend", &actual, 1.0);
    }
    assert!(last.energy_after < first.energy_before);

    let stats = engine.stats();
    assert_eq!(stats.feedback_count, 31);
    assert!(stats.predictions >= 1);
    assert!(stats.mean_energy_after <= stats.mean_energy_before + 1e-6);
}
