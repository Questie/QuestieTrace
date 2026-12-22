//! The merge of questKeys.requiredLevel: the lowest level a quest was accepted at.
//! Port of `extract/merge/quest/requiredLevel.ts`.

use crate::observation::Observation;

/// The lowest acceptance level across sessions.
pub fn merge(observations: &[Observation<f64>]) -> f64 {
    observations.iter().map(|o| o.value).fold(f64::INFINITY, f64::min)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;

    #[test]
    fn merge_takes_the_minimum_across_sessions() {
        let obs = |level| Observation::new(96659, level, Confidence::Medium, 0.0);
        assert_eq!(merge(&[obs(30.0), obs(25.0), obs(28.0)]), 25.0);
    }
}
