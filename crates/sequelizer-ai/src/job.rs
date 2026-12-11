//! The jobs a model does in Sequelizer. Each has its own model, so a fast,
//! cheap one can do the background work while a careful one answers.

use crate::{ModelInfo, models};

/// One of the things the AI is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Job {
    /// The assistant panel's answers, and ⌘K edits in the editor.
    Answers,
    /// The database review, which asks before each run.
    Review,
    /// Table memory: a card per table, written when a table changes shape.
    Memory,
}

impl Job {
    /// Every job, in the order the settings screen lists them.
    pub const ALL: [Self; 3] = [Self::Answers, Self::Review, Self::Memory];

    /// The key the choice is stored under; never changes.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Answers => "answers",
            Self::Review => "review",
            Self::Memory => "memory",
        }
    }

    /// The job read back from its stored key.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|job| job.key() == key)
    }

    /// Its name on the settings screen.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Answers => "Answers and ⌘K edits",
            Self::Review => "Database review",
            Self::Memory => "Table memory",
        }
    }

    /// Where in the app it is used.
    #[must_use]
    pub const fn used_in(self) -> &'static str {
        match self {
            Self::Answers => "Assistant panel, editor ⌘K",
            Self::Review => "AI › Review (asks before each run)",
            Self::Memory => "Background, when a table changes shape",
        }
    }

    /// Whether its model must call tools. Answers read the catalog and run
    /// read-only queries through tools; the others are given what they need.
    #[must_use]
    pub const fn needs_tools(self) -> bool {
        matches!(self, Self::Answers | Self::Review)
    }
}

impl Job {
    /// The model suggested for this job when `vendor` is the first provider
    /// set up: for background table memory the cheapest current model; for
    /// answers and the review the middle one by price, which for most
    /// vendors is their balanced model rather than their smallest or their
    /// most expensive. Only priced, current models, with tools where the
    /// job needs them. `None` when the catalog prices none (local servers):
    /// the person picks.
    #[must_use]
    pub fn suggested_model(self, vendor: &str) -> Option<ModelInfo<'static>> {
        let mut priced: Vec<(ModelInfo<'static>, f64)> = models(vendor)
            .filter(|model| !model.deprecated() && (model.calls_tools() || !self.needs_tools()))
            .filter_map(|model| {
                model
                    .price_per_million()
                    .map(|(input, output)| (model, input + output))
            })
            .collect();
        priced.sort_by(|(_, a), (_, b)| a.total_cmp(b));
        let at = match self {
            Self::Memory => 0,
            Self::Answers | Self::Review => priced.len() / 2,
        };
        priced.get(at).map(|(model, _)| *model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_a_middle_model_for_answers_and_the_cheapest_for_memory() {
        let price = |m: ModelInfo<'_>| m.price_per_million().map(|(i, o)| i + o);
        let answers = Job::Answers.suggested_model("anthropic").unwrap();
        let memory = Job::Memory.suggested_model("anthropic").unwrap();
        assert!(answers.calls_tools());
        assert!(!answers.deprecated() && !memory.deprecated());
        assert!(price(memory) <= price(answers));
        let cheapest = models("anthropic")
            .filter(|m| !m.deprecated())
            .filter_map(price)
            .fold(f64::INFINITY, f64::min);
        assert_eq!(price(memory), Some(cheapest));
    }

    #[test]
    fn suggests_nothing_where_nothing_is_priced() {
        assert!(Job::Answers.suggested_model("nobody").is_none());
    }

    #[test]
    fn keys_read_back() {
        for job in Job::ALL {
            assert_eq!(Job::from_key(job.key()), Some(job));
        }
        assert_eq!(Job::from_key("nothing"), None);
    }
}
