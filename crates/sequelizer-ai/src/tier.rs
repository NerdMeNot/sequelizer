//! Two models of one provider, the cheaper asked first: which are cheap
//! enough for it, what each costs, and what they are called side by side.

use crate::cloud::spread;
use crate::{Group, Lists, ModelInfo, group, lists, models};

/// How many times less than the other a model must cost to go first. It
/// answers twice, and about one question in six goes on to the other, so
/// one at half the price would save nothing.
const TIMES_LESS: f64 = 3.;
/// The most offered: a provider's older ones add nothing.
const MOST: usize = 6;

/// List prices in USD per million tokens, in and out, of `vendor`'s model
/// `id`: its own, a server's by its maker's name for it, or those of the
/// newest of its family where it is too new for the catalog. `None` on
/// this Mac, and where nobody says.
#[must_use]
pub fn price_of(vendor: &str, id: &str) -> Option<(f64, f64)> {
    if group(vendor) == Group::OnThisMac {
        return None;
    }
    let listed = match lists(vendor) {
        Lists::Server | Lists::Typed => return crate::listed_as(id)?.price_per_million(),
        Lists::Catalog | Lists::Account => models(vendor).find(|model| model.id() == id),
    };
    listed
        .and_then(ModelInfo::price_per_million)
        .or_else(|| kin(vendor, id)?.price_per_million())
}

/// The newest priced model of the same family: `claude-sonnet-5-5` for a
/// `claude-sonnet-5-6` the catalog doesn't know yet.
pub(crate) fn kin(vendor: &str, id: &str) -> Option<ModelInfo<'static>> {
    let family = family(id);
    models(vendor)
        .filter(|model| model.price_per_million().is_some())
        .filter(|model| !model.deprecated() && self::family(model.id()) == family)
        .max_by_key(|model| model.released())
}

/// A model's name without its version: `claude-sonnet-5-6` is a
/// `claude`, `sonnet`.
fn family(id: &str) -> Vec<&str> {
    let versioned = |part: &&str| part.chars().all(|c| c.is_ascii_digit() || c == '.');
    id.split('-').filter(|part| !versioned(part)).collect()
}

/// What in and out come to together: how two models' prices are compared.
fn sum((input, output): (f64, f64)) -> f64 {
    input + output
}

/// How many times less `first` costs than `then`, both of `vendor`.
#[must_use]
pub fn times_less(vendor: &str, first: &str, then: &str) -> Option<f64> {
    let (first, then) = (price_of(vendor, first)?, price_of(vendor, then)?);
    (sum(first) > 0.).then(|| sum(then) / sum(first))
}

/// The models of `vendor` that may answer before its `model` does, the
/// newest first: current ones that call tools, for a fraction of the
/// price, reached the same way. None where the provider's own list says
/// what there is, or where nothing is priced.
#[must_use]
pub fn cheaper(vendor: &str, model: &str) -> Vec<ModelInfo<'static>> {
    if !matches!(lists(vendor), Lists::Catalog | Lists::Account) {
        return Vec::new();
    }
    // Bedrock's region, and the maker where many makers are behind one door.
    let way = |id: &'_ str| -> (Box<str>, Option<Box<str>>) {
        let maker = id.split_once('/').map(|(maker, _)| maker.into());
        (spread(id).0.into(), maker)
    };
    let theirs = way(model);
    let mut found: Vec<ModelInfo<'static>> = models(vendor)
        .filter(|other| !other.deprecated() && other.calls_tools() && !dated(vendor, other.id()))
        .filter(|other| crate::server::answers(other.id()) && way(other.id()) == theirs)
        .filter(|other| {
            times_less(vendor, other.id(), model).is_some_and(|times| times >= TIMES_LESS)
        })
        .collect();
    found.sort_by(|a, b| {
        (b.released().cmp(&a.released())).then_with(|| a.id().len().cmp(&b.id().len()))
    });
    found.truncate(MOST);
    found
}

/// Whether `id` is another's name with the day it is from: the same model.
fn dated(vendor: &str, id: &str) -> bool {
    id.rsplit_once('-').is_some_and(|(name, day)| {
        day.len() == 8
            && day.chars().all(|c| c.is_ascii_digit())
            && models(vendor).any(|model| model.id() == name)
    })
}

/// What two models are called beside each other, as short as still tells
/// them apart: Haiku and Sonnet, of Claude Haiku 5.5 and Claude Sonnet 5.5.
#[must_use]
pub fn short_names(first: &str, then: &str) -> (Box<str>, Box<str>) {
    let both = |short: fn(&str) -> &str| {
        let (a, b) = (short(first), short(then));
        (!a.is_empty() && !b.is_empty() && a != b).then(|| (a.into(), b.into()))
    };
    let claude = first.starts_with("Claude ") && then.starts_with("Claude ");
    let shorter = claude
        .then(|| both(unversioned).or_else(|| both(bare)))
        .flatten();
    shorter.unwrap_or_else(|| (first.into(), then.into()))
}

/// Its name without its maker's: every one of the two has it.
fn bare(name: &str) -> &str {
    name.strip_prefix("Claude ").unwrap_or(name)
}

fn unversioned(name: &str) -> &str {
    bare(name).trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ' ')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_too_new_for_the_catalog_costs_as_its_family_does() {
        let known = price_of("anthropic", "claude-sonnet-5-5").unwrap();
        assert!(
            models("anthropic").all(|model| model.id() != "claude-sonnet-5-99"),
            "one nobody has listed"
        );
        assert_eq!(price_of("anthropic", "claude-sonnet-5-99"), Some(known));
        assert_ne!(price_of("anthropic", "claude-haiku-5-99"), Some(known));
        assert_eq!(price_of("anthropic", "somebody-else"), None);
        assert_eq!(price_of("ollama", "claude-sonnet-5-5"), None, "on this Mac");
        assert_eq!(price_of("compatible", "claude-sonnet-5-5"), Some(known));
    }

    #[test]
    fn only_a_fraction_of_the_price_goes_first() {
        let ids = |vendor, model| -> Vec<&str> {
            cheaper(vendor, model)
                .into_iter()
                .map(ModelInfo::id)
                .collect()
        };
        assert_eq!(
            ids("anthropic", "claude-sonnet-5-5"),
            ["claude-haiku-5-5"],
            "one at half the price saves nothing asked twice"
        );
        assert_eq!(
            ids("anthropic", "claude-opus-5-5"),
            ["claude-haiku-5-5", "claude-haiku-4-5"],
            "the newest first, each once"
        );
        assert_eq!(ids("anthropic", "claude-haiku-5-5").len(), 0);
        assert_eq!(ids("lmstudio", "qwen").len(), 0);
        for model in cheaper("openrouter", "anthropic/claude-sonnet-5.5") {
            assert!(model.id().starts_with("anthropic/"), "{}", model.id());
        }
        for model in cheaper(crate::BEDROCK, "eu.anthropic.claude-sonnet-5-5") {
            assert!(model.id().starts_with("eu."), "{}", model.id());
        }
        let times = times_less("anthropic", "claude-haiku-5-5", "claude-sonnet-5-5").unwrap();
        assert!((times - 20.).abs() < 0.01, "{times}");
    }

    #[test]
    fn two_models_are_called_as_short_as_tells_them_apart() {
        let short = |a, b| {
            let (a, b) = short_names(a, b);
            format!("{a}, {b}")
        };
        assert_eq!(
            short("Claude Haiku 5.5", "Claude Sonnet 5.5"),
            "Haiku, Sonnet"
        );
        assert_eq!(
            short("Claude Sonnet 5", "Claude Sonnet 5.5"),
            "Sonnet 5, Sonnet 5.5"
        );
        assert_eq!(
            short("GPT-6 Luna", "GPT-6.2 Sol"),
            "GPT-6 Luna, GPT-6.2 Sol"
        );
    }
}
