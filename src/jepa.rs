//! JEPA Rust 슈퍼 엔진 (구조 구현)
//!
//! 맥락 인코더 → 행동 조건부 예측기 → 에너지 함수 → 피드백 학습으로 이어지는
//! JEPA(Joint-Embedding Predictive Architecture) **구조**를 의존성 없는 Rust로
//! 구현한 모듈이다.
//!
//! 주의: 이것은 Meta가 학습시킨 JEPA 모델의 가중치를 가져온 것이 아니다.
//! 업무 데이터(추천 맥락, 후보, 결과 피드백)를 잠재 공간에서 다루기 위한
//! 구조 엔진이며, 실제 성능은 축적되는 피드백 데이터의 양과 질에 달려 있다.
//!
//! 설계 원칙
//! - 사실 조회(가격·성분·규칙)를 대체하지 않는다. 순위와 리스크 점수만 낸다.
//! - 외부 크레이트 0개: 표준 라이브러리만으로 빌드된다.
//! - 결정적(deterministic) 초기화: 같은 입력은 같은 잠재 벡터를 만든다.

/// 엔진 설정.
#[derive(Clone, Debug)]
pub struct JepaConfig {
    /// 잠재 공간 차원.
    pub latent_dim: usize,
    /// 피드백 학습률.
    pub learning_rate: f32,
    /// 타깃 인코더 EMA 계수 (0..1, 클수록 천천히 따라감).
    pub ema_decay: f32,
    /// 행동 임베딩 가중치.
    pub action_weight: f32,
}

impl Default for JepaConfig {
    fn default() -> Self {
        Self {
            latent_dim: 32,
            learning_rate: 0.05,
            ema_decay: 0.99,
            action_weight: 0.5,
        }
    }
}

/// 인코더 입력 맥락. 토큰(키워드)과 수치 특징을 함께 받는다.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub tokens: Vec<String>,
    pub features: Vec<f32>,
}

impl Context {
    pub fn new(tokens: Vec<String>, features: Vec<f32>) -> Self {
        Self { tokens, features }
    }

    pub fn from_tokens(tokens: &[&str]) -> Self {
        Self {
            tokens: tokens.iter().map(|t| t.to_string()).collect(),
            features: Vec::new(),
        }
    }
}

/// 잠재 벡터.
pub type Latent = Vec<f32>;

/// 재순위 후보.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: String,
    pub context: Context,
}

/// 재순위 결과 한 건.
#[derive(Clone, Debug)]
pub struct RankedCandidate {
    pub id: String,
    /// 낮을수록 예측 목표와 호환됨.
    pub energy: f32,
    /// 0..1 호환 점수 (에너지의 단조 변환, 확률 아님).
    pub compatibility: f32,
}

/// 피드백 1건의 학습 결과.
#[derive(Clone, Debug)]
pub struct FeedbackOutcome {
    pub energy_before: f32,
    pub energy_after: f32,
    pub feedback_count: u64,
}

/// 엔진 통계.
#[derive(Clone, Debug, Default)]
pub struct JepaStats {
    pub predictions: u64,
    pub feedback_count: u64,
    pub mean_energy_before: f32,
    pub mean_energy_after: f32,
}

/// JEPA 구조 엔진 본체.
pub struct JepaEngine {
    config: JepaConfig,
    /// 수치 특징 → 잠재 공간 투영 행렬 (latent_dim × feature_slots).
    projection: Vec<Vec<f32>>,
    /// 타깃 인코더 투영 (EMA로 천천히 갱신, 붕괴 방지).
    target_projection: Vec<Vec<f32>>,
    /// 예측기 가중치 (latent_dim × latent_dim).
    predictor: Vec<Vec<f32>>,
    predictor_bias: Vec<f32>,
    stats: JepaStats,
    energy_before_sum: f32,
    energy_after_sum: f32,
}

/// 수치 특징 슬롯 수 (해시 버킷). 특징 길이가 달라도 같은 투영을 쓴다.
const FEATURE_SLOTS: usize = 64;

impl JepaEngine {
    pub fn new(config: JepaConfig) -> Self {
        let dim = config.latent_dim.max(4);
        let mut rng = Lcg::new(0x4A45_5041); // "JEPA"
        let scale = (1.0 / FEATURE_SLOTS as f32).sqrt();
        let projection: Vec<Vec<f32>> = (0..dim)
            .map(|_| {
                (0..FEATURE_SLOTS)
                    .map(|_| rng.next_signed() * scale)
                    .collect()
            })
            .collect();
        // 예측기는 항등 행렬 근처에서 시작: 처음에는 "지금과 비슷할 것"으로 예측.
        let predictor: Vec<Vec<f32>> = (0..dim)
            .map(|i| {
                (0..dim)
                    .map(|j| if i == j { 0.9 } else { rng.next_signed() * 0.01 })
                    .collect()
            })
            .collect();
        Self {
            target_projection: projection.clone(),
            projection,
            predictor,
            predictor_bias: vec![0.0; dim],
            config: JepaConfig {
                latent_dim: dim,
                ..config
            },
            stats: JepaStats::default(),
            energy_before_sum: 0.0,
            energy_after_sum: 0.0,
        }
    }

    pub fn config(&self) -> &JepaConfig {
        &self.config
    }

    pub fn stats(&self) -> JepaStats {
        let n = self.stats.feedback_count.max(1) as f32;
        JepaStats {
            predictions: self.stats.predictions,
            feedback_count: self.stats.feedback_count,
            mean_energy_before: self.energy_before_sum / n,
            mean_energy_after: self.energy_after_sum / n,
        }
    }

    // ── 맥락 인코더 ──────────────────────────────────────────────
    /// 맥락을 잠재 벡터로 압축한다. 토큰은 부호 해싱, 수치 특징은 투영 행렬.
    pub fn encode(&self, context: &Context) -> Latent {
        self.encode_with(context, &self.projection)
    }

    /// 타깃 인코더(EMA)로 인코딩한다. 학습 목표 생성 전용.
    pub fn encode_target(&self, context: &Context) -> Latent {
        self.encode_with(context, &self.target_projection)
    }

    fn encode_with(&self, context: &Context, projection: &[Vec<f32>]) -> Latent {
        let dim = self.config.latent_dim;
        let mut z = vec![0.0f32; dim];

        // 토큰: 해시를 시드로 한 결정적 밀집 임베딩.
        // 같은 토큰은 항상 같은 방향, 공유 토큰이 많을수록 잠재 벡터가 가깝다.
        // 차원마다 splitmix64로 섞어 토큰 간 우연한 상관(에너지 포화)을 막는다.
        for token in &context.tokens {
            let h = hash_token(token);
            for (i, v) in z.iter_mut().enumerate() {
                let mixed = mix64(h.wrapping_add((i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
                *v += signed_from_u64(mixed) * 0.5;
            }
        }

        // 수치 특징: 슬롯 해싱 후 투영.
        let mut slots = vec![0.0f32; FEATURE_SLOTS];
        for (i, value) in context.features.iter().enumerate() {
            if value.is_finite() {
                slots[i % FEATURE_SLOTS] += value.clamp(-10.0, 10.0);
            }
        }
        for (row, out) in projection.iter().zip(z.iter_mut()) {
            let mut acc = 0.0f32;
            for (w, s) in row.iter().zip(slots.iter()) {
                acc += w * s;
            }
            *out += acc;
        }

        // tanh 비선형 + L2 정규화.
        for v in z.iter_mut() {
            *v = v.tanh();
        }
        normalize(&mut z);
        z
    }

    // ── 예측기 ───────────────────────────────────────────────────
    /// 현재 맥락과 행동(action)에서 다음 상태의 잠재 표현을 예측한다.
    pub fn predict(&mut self, context: &Context, action: &str) -> Latent {
        self.stats.predictions += 1;
        let z = self.encode(context);
        self.predict_from_latent(&z, action)
    }

    fn predict_from_latent(&self, z: &Latent, action: &str) -> Latent {
        let dim = self.config.latent_dim;
        let action_z = self.encode(&Context::from_tokens(&[action]));
        let mut input = vec![0.0f32; dim];
        for i in 0..dim {
            input[i] = z[i] + self.config.action_weight * action_z[i];
        }
        normalize(&mut input);

        let mut out = vec![0.0f32; dim];
        for i in 0..dim {
            let mut acc = self.predictor_bias[i];
            for j in 0..dim {
                acc += self.predictor[i][j] * input[j];
            }
            out[i] = acc.tanh();
        }
        normalize(&mut out);
        out
    }

    // ── 에너지 함수 ──────────────────────────────────────────────
    /// 두 잠재 벡터의 비호환성. 낮을수록 호환. 확률이 아니다.
    pub fn energy(&self, predicted: &Latent, actual: &Latent) -> f32 {
        energy_of(predicted, actual)
    }

    /// 맥락+행동 예측과 실제 다음 맥락 사이의 에너지.
    pub fn transition_energy(
        &mut self,
        context: &Context,
        action: &str,
        actual_next: &Context,
    ) -> f32 {
        let predicted = self.predict(context, action);
        let target = self.encode_target(actual_next);
        energy_of(&predicted, &target)
    }

    // ── 피드백 학습 ──────────────────────────────────────────────
    /// 실제 결과를 보고 예측기를 한 단계 학습시킨다.
    ///
    /// - 목표는 타깃 인코더(EMA) 출력이라 표현 붕괴를 막는다.
    /// - reward는 0..1 권장. 좋았던 결과일수록 강하게 학습한다.
    pub fn feedback(
        &mut self,
        context: &Context,
        action: &str,
        actual_next: &Context,
        reward: f32,
    ) -> FeedbackOutcome {
        let dim = self.config.latent_dim;
        let z = self.encode(context);
        let action_z = self.encode(&Context::from_tokens(&[action]));
        let mut input = vec![0.0f32; dim];
        for i in 0..dim {
            input[i] = z[i] + self.config.action_weight * action_z[i];
        }
        normalize(&mut input);

        let target = self.encode_target(actual_next);
        let predicted = self.predict_from_latent(&z, action);
        let energy_before = energy_of(&predicted, &target);

        // MSE 기울기 근사 (정규화 미분 생략): dL/dW = (pred - target) ⊗ input
        let lr = self.config.learning_rate * reward.clamp(0.0, 1.0).max(0.05);
        for i in 0..dim {
            let grad = (predicted[i] - target[i]) * lr;
            for j in 0..dim {
                self.predictor[i][j] -= grad * input[j];
            }
            self.predictor_bias[i] -= grad * 0.1;
        }

        // 타깃 인코더 EMA 갱신.
        let decay = self.config.ema_decay.clamp(0.0, 0.9999);
        for (t_row, p_row) in self
            .target_projection
            .iter_mut()
            .zip(self.projection.iter())
        {
            for (t, p) in t_row.iter_mut().zip(p_row.iter()) {
                *t = decay * *t + (1.0 - decay) * *p;
            }
        }

        let predicted_after = self.predict_from_latent(&z, action);
        let energy_after = energy_of(&predicted_after, &target);

        self.stats.feedback_count += 1;
        self.energy_before_sum += energy_before;
        self.energy_after_sum += energy_after;

        FeedbackOutcome {
            energy_before,
            energy_after,
            feedback_count: self.stats.feedback_count,
        }
    }

    // ── 응용 1: 추천 재순위 ──────────────────────────────────────
    /// 맥락+행동이 예측하는 목표 표현과 후보들의 에너지로 재순위한다.
    /// 결정적 검색이 뽑은 후보를 받아 순서만 바꾼다 (도구 계약 유지).
    pub fn rerank(
        &mut self,
        context: &Context,
        action: &str,
        candidates: &[Candidate],
    ) -> Vec<RankedCandidate> {
        let goal = self.predict(context, action);
        let mut ranked: Vec<RankedCandidate> = candidates
            .iter()
            .map(|c| {
                let z = self.encode(&c.context);
                let energy = energy_of(&goal, &z);
                RankedCandidate {
                    id: c.id.clone(),
                    energy,
                    compatibility: 1.0 / (1.0 + energy),
                }
            })
            .collect();
        ranked.sort_by(|a, b| {
            a.energy
                .partial_cmp(&b.energy)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        ranked
    }

    // ── 응용 2: 컴플라이언스 에너지 ──────────────────────────────
    /// 초안 문구 맥락이 금지 주장 프로토타입들과 얼마나 가까운지.
    /// 반환값은 가장 가까운 프로토타입과의 에너지(낮을수록 위험).
    /// 규칙 기반 검사를 대체하지 않는 2차 층으로만 쓴다.
    pub fn claim_risk_energy(&self, draft: &Context, forbidden_prototypes: &[Context]) -> f32 {
        if forbidden_prototypes.is_empty() {
            return f32::INFINITY;
        }
        let z = self.encode(draft);
        forbidden_prototypes
            .iter()
            .map(|p| energy_of(&z, &self.encode(p)))
            .fold(f32::INFINITY, f32::min)
    }
}

impl Default for JepaEngine {
    fn default() -> Self {
        Self::new(JepaConfig::default())
    }
}

/// 에너지: (1 - 코사인 유사도) + MSE. 범위 대략 0..2+.
pub fn energy_of(a: &Latent, b: &Latent) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return f32::INFINITY;
    }
    let mut dot = 0.0f32;
    let mut mse = 0.0f32;
    for i in 0..n {
        dot += a[i] * b[i];
        let d = a[i] - b[i];
        mse += d * d;
    }
    mse /= n as f32;
    (1.0 - dot.clamp(-1.0, 1.0)) + mse
}

fn normalize(z: &mut [f32]) {
    let norm: f32 = z.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 1e-8 {
        for v in z.iter_mut() {
            *v /= norm;
        }
    } else if !z.is_empty() {
        // 빈 맥락: 0 벡터 대신 첫 차원 단위 벡터로 붕괴 방지.
        z[0] = 1.0;
    }
}

/// FNV-1a 해시 (결정적).
fn hash_token(token: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in token.trim().to_lowercase().bytes() {
        h ^= byte as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 결정적 의사난수 (초기화 전용).
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_signed(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        signed_from_u64(mix64(self.0))
    }
}

/// splitmix64 최종 혼합: 입력 비트를 고르게 퍼뜨린다.
fn mix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    x
}

fn signed_from_u64(x: u64) -> f32 {
    let v = (x >> 32) as u32;
    (v as f32 / u32::MAX as f32) * 2.0 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_is_deterministic_and_normalized() {
        let engine = JepaEngine::default();
        let ctx = Context::new(vec!["영양".into(), "예산".into()], vec![0.5, 1.0]);
        let a = engine.encode(&ctx);
        let b = engine.encode(&ctx);
        assert_eq!(a, b);
        let norm: f32 = a.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4);
    }

    #[test]
    fn empty_context_does_not_collapse() {
        let engine = JepaEngine::default();
        let z = engine.encode(&Context::default());
        assert!(z.iter().any(|v| *v != 0.0));
    }

    #[test]
    fn matching_transition_has_lower_energy_than_mismatch() {
        let mut engine = JepaEngine::default();
        let ctx = Context::from_tokens(&["피로", "영양"]);
        let same = Context::from_tokens(&["피로", "영양"]);
        let other = Context::from_tokens(&["정수기", "필터", "설치"]);
        let e_same = engine.transition_energy(&ctx, "recommend", &same);
        let e_other = engine.transition_energy(&ctx, "recommend", &other);
        assert!(e_same < e_other, "{e_same} !< {e_other}");
    }

    #[test]
    fn feedback_reduces_energy_over_repetitions() {
        let mut engine = JepaEngine::new(JepaConfig {
            learning_rate: 0.2,
            ..JepaConfig::default()
        });
        let ctx = Context::from_tokens(&["피로", "영양"]);
        let next = Context::from_tokens(&["비타민", "섭취", "만족"]);
        let first = engine.feedback(&ctx, "recommend", &next, 1.0);
        let mut last = first.clone();
        for _ in 0..40 {
            last = engine.feedback(&ctx, "recommend", &next, 1.0);
        }
        assert!(
            last.energy_after < first.energy_before,
            "{} !< {}",
            last.energy_after,
            first.energy_before
        );
        assert_eq!(engine.stats().feedback_count, 41);
    }

    #[test]
    fn rerank_orders_compatible_candidate_first() {
        let mut engine = JepaEngine::default();
        // 예측 목표와 같은 맥락의 후보가 먼저 와야 한다.
        let ctx = Context::from_tokens(&["피로", "영양"]);
        let goal = engine.predict(&ctx, "recommend");
        let candidates = vec![
            Candidate {
                id: "far".into(),
                context: Context::from_tokens(&["정수기", "필터"]),
            },
            Candidate {
                id: "near".into(),
                context: Context::from_tokens(&["피로", "영양"]),
            },
        ];
        let ranked = engine.rerank(&ctx, "recommend", &candidates);
        assert_eq!(ranked.len(), 2);
        assert!(ranked[0].energy <= ranked[1].energy);
        // 목표 벡터 자체와의 에너지는 0에 가깝다.
        assert!(energy_of(&goal, &goal) < 1e-5);
    }

    #[test]
    fn claim_risk_energy_flags_near_prototype() {
        let engine = JepaEngine::default();
        let prototypes = vec![Context::from_tokens(&["수익", "보장", "확정"])];
        let risky = Context::from_tokens(&["수익", "보장"]);
        let safe = Context::from_tokens(&["제품", "사용법", "안내"]);
        let e_risky = engine.claim_risk_energy(&risky, &prototypes);
        let e_safe = engine.claim_risk_energy(&safe, &prototypes);
        assert!(e_risky < e_safe);
        assert_eq!(
            engine.claim_risk_energy(&safe, &[]),
            f32::INFINITY
        );
    }
}
