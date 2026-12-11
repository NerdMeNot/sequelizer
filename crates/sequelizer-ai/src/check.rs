//! A provider's key, checked before anything is saved: one tiny request,
//! and the provider's exact answer.

use std::time::{Duration, Instant};

use crate::{Ask, Error, Gateway, ModelInfo, Spend, models};

/// What the check asks. The reply is shown as the provider gave it.
pub const CHECK_PROMPT: &str = "Reply with OK";

/// The most the reply may use. A few tokens, not one: some models spend
/// their first tokens before any text, and an empty reply would look like
/// a failure when the key is fine.
const CHECK_TOKENS: u64 = 16;

/// A check that passed.
#[derive(Debug)]
pub struct Checked {
    /// The reply, as the model gave it.
    pub reply: Box<str>,
    /// How long the provider took, request to reply.
    pub elapsed: Duration,
    /// What it used and cost.
    pub spend: Spend,
}

impl Gateway {
    /// Sends the check's one tiny request.
    pub async fn check(&self) -> Result<Checked, Error> {
        let started = Instant::now();
        let answer = self
            .ask(&Ask::new(CHECK_PROMPT).with_max_tokens(CHECK_TOKENS))
            .await?;
        Ok(Checked {
            reply: answer.text.trim().into(),
            elapsed: started.elapsed(),
            spend: answer.spend,
        })
    }
}

/// The model a vendor's key is checked with: its cheapest current model
/// with a list price, or any current one when none is priced. `None` when
/// the catalog lists no current model (local servers list their own).
#[must_use]
pub fn check_model(vendor: &str) -> Option<ModelInfo<'static>> {
    let current = || models(vendor).filter(|model| !model.deprecated());
    current()
        .filter_map(|model| {
            model
                .price_per_million()
                .map(|(input, output)| (model, input + output))
        })
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(model, _)| model)
        .or_else(|| current().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_with_the_cheapest_current_model() {
        let model = check_model("anthropic").unwrap();
        let price = |m: ModelInfo<'_>| m.price_per_million().map(|(i, o)| i + o);
        let cheapest = models("anthropic")
            .filter(|m| !m.deprecated())
            .filter_map(price)
            .fold(f64::INFINITY, f64::min);
        assert_eq!(price(model), Some(cheapest));
        assert!(!model.deprecated());
    }

    #[test]
    fn a_vendor_with_no_models_has_no_check_model() {
        assert!(check_model("nobody").is_none());
    }
}
