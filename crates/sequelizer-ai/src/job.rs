//! What the AI is used for, and the model suggested for it.

use crate::{ModelInfo, models};

/// What the chosen model is stored under, and what its use is counted as:
/// the answers in Converse, edits in the editor, and describing a database.
/// Never changes.
pub const ANSWERS: &str = "answers";

/// The model suggested when `vendor` is the first provider set up: the
/// middle one by price, which for most vendors is their balanced model
/// rather than their smallest or their most expensive. Only priced, current
/// models that call tools, which read the catalog and run the reads. `None`
/// when the catalog prices none (local servers): the person picks.
#[must_use]
pub fn suggested_model(vendor: &str) -> Option<ModelInfo<'static>> {
    let mut priced: Vec<(ModelInfo<'static>, f64)> = models(vendor)
        .filter(|model| !model.deprecated() && model.calls_tools())
        .filter_map(|model| {
            model
                .price_per_million()
                .map(|(input, output)| (model, input + output))
        })
        .collect();
    priced.sort_by(|(_, a), (_, b)| a.total_cmp(b));
    priced.get(priced.len() / 2).map(|(model, _)| *model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_a_middle_model() {
        let price = |m: ModelInfo<'_>| m.price_per_million().map(|(i, o)| i + o);
        let answers = suggested_model("anthropic").unwrap();
        assert!(answers.calls_tools() && !answers.deprecated());
        let current = models("anthropic").filter(|m| !m.deprecated() && m.calls_tools());
        let prices: Vec<f64> = current.filter_map(price).collect();
        let below = prices.iter().filter(|p| Some(**p) < price(answers)).count();
        let above = prices.iter().filter(|p| Some(**p) > price(answers)).count();
        assert!(below <= prices.len() / 2 && above <= prices.len() / 2);
    }

    #[test]
    fn suggests_nothing_where_nothing_is_priced() {
        assert!(suggested_model("nobody").is_none());
    }
}
