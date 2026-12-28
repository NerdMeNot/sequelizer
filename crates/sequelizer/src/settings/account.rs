//! A provider that is the person's own cloud account: Amazon Bedrock and
//! Google Vertex AI. It has no key to paste. The sign-in is the one the
//! cloud's own tools keep on this Mac; whose it is, and where, is typed.

use gpui::{Context, Div, ParentElement, Styled, div, px};
use sequelizer_ai::{Account, BEDROCK, LocalModel, ModelInfo, Trouble, VERTEX, account_models};

use super::provider::one_not_listed;
use super::{Checking, ModelRow, Settings, labelled};
use crate::theme::Palette;
use crate::theme::size::S3;

impl Settings {
    /// Whose account and where, as typed, or what is wrong with it.
    pub(super) fn typed_account(&self, vendor: &str, cx: &gpui::App) -> Result<Box<str>, Trouble> {
        let typed = Account {
            who: self.account.read(cx).text().trim(),
            place: self.region.read(cx).text().trim(),
        };
        if vendor == VERTEX && typed.who.is_empty() {
            return Err(Trouble::new(
                "No project",
                "Type the id of your Google Cloud project, such as shop-314159.",
            ));
        }
        if typed.place.is_empty() {
            return Err(if vendor == VERTEX {
                Trouble::new(
                    "No location",
                    "Type where to ask it: global, or one like europe-west4.",
                )
            } else {
                Trouble::new(
                    "No region",
                    "Type the region you use Bedrock in, such as eu-west-1.",
                )
            });
        }
        if !typed.is_sound(vendor) {
            return Err(Trouble::new(
                "That can't be right",
                if vendor == VERTEX {
                    "A project's id and a location are small letters, digits and dashes: shop-314159 and europe-west4."
                } else {
                    "A region is small letters, digits and dashes, such as eu-west-1."
                },
            ));
        }
        Ok(typed.written().into())
    }

    /// Shows the models the account's region has, to pick one from.
    pub(super) fn list_account(&mut self, vendor: &'static str, cx: &mut Context<Self>) {
        let address = match self.typed_account(vendor, cx) {
            Ok(address) => address,
            Err(trouble) => return self.failed(trouble, cx),
        };
        let models = account_models(vendor, Some(&address))
            .into_iter()
            .map(|model| LocalModel {
                id: model.id().into(),
                calls_tools: Some(true),
            })
            .collect();
        self.checking = Checking::Pick(models);
        self.filter.update(cx, |field, cx| field.set_text("", cx));
        cx.notify();
    }

    /// The models an account set up has, with the one named by hand.
    pub(super) fn account_rows(
        &self,
        vendor: &'static str,
        row: impl Fn(ModelInfo<'_>) -> ModelRow,
    ) -> Vec<ModelRow> {
        let Some(provider) = self.provider(vendor) else {
            return Vec::new();
        };
        let listed: Vec<ModelRow> = account_models(vendor, provider.address.as_deref())
            .into_iter()
            .map(row)
            .collect();
        let named = one_not_listed(vendor, provider, &listed);
        named.into_iter().chain(listed).collect()
    }

    pub(super) fn account_fields(&self, vendor: &str, palette: &Palette) -> Div {
        let google = vendor == VERTEX;
        let [who, who_note] = if google {
            [
                "Project",
                "Its id, not its name: shop-314159. Sign in first, in a terminal: gcloud auth login",
            ]
        } else {
            [
                "AWS profile",
                "From aws configure list-profiles. Empty is the usual one. Sequelizer keeps none of its keys.",
            ]
        };
        let [place, place_note] = if google {
            [
                "Location",
                "global has every model; one like europe-west4 keeps requests there.",
            ]
        } else {
            [
                "Region",
                "Where you use Bedrock, such as us-east-1 or eu-west-1.",
            ]
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(labelled(palette, who, &self.account, who_note))
            .child(labelled(palette, place, &self.region, place_note))
            .child(labelled(
                palette,
                "Model",
                &self.model,
                if google {
                    "Leave empty to pick from a list."
                } else {
                    "Leave empty to pick from a list, or type a model's id or an inference profile's ARN."
                },
            ))
    }
}

/// "The profile acme, in eu-west-1".
pub(super) fn account_words(vendor: &str, address: &str) -> String {
    let Account { who, place } = Account::read(address);
    match (vendor, who) {
        (BEDROCK, "") => format!("This Mac's usual AWS sign-in, in {place}"),
        (BEDROCK, _) => format!("The AWS profile {who}, in {place}"),
        _ => format!("The project {who}, in {place}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_is_said_in_words() {
        assert_eq!(
            account_words(BEDROCK, "/eu-west-1"),
            "This Mac's usual AWS sign-in, in eu-west-1"
        );
        assert_eq!(
            account_words(BEDROCK, "acme/us-east-1"),
            "The AWS profile acme, in us-east-1"
        );
        assert_eq!(
            account_words(VERTEX, "shop/global"),
            "The project shop, in global"
        );
    }
}
