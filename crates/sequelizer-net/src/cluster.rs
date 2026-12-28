//! The clusters `kubectl` knows and what they are divided into, asked for a
//! list to pick from. Only `kubectl` reads its settings and signs in.

use std::ffi::OsString;
use std::time::Duration;

use crate::WayFailure;
use crate::helper::{answers, path};

/// Reading its own settings takes no network.
const CONTEXTS: Duration = Duration::from_secs(10);
/// A cluster may have the person sign in first, in their browser.
const NAMESPACES: Duration = Duration::from_secs(60);

/// What begins each line that is an answer.
const MARK: &str = "sequelizer:";
/// What begins the line that names the current context.
const CURRENT: &str = "current\t";
const CONTEXTS_AS: &str = concat!(
    r#"jsonpath={range .contexts[*]}{"sequelizer:context\t"}{.name}{"\n"}{end}"#,
    r#"{"sequelizer:current\t"}{.current-context}{"\n"}"#
);
const NAMES_AS: &str = r#"jsonpath={range .items[*]}{"sequelizer:"}{.metadata.name}{"\n"}{end}"#;

/// The clusters, as `kubectl` calls them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contexts {
    pub names: Vec<Box<str>>,
    /// The one used where none is named.
    pub current: Option<Box<str>>,
}

/// Those in the person's settings.
pub async fn contexts() -> Result<Contexts, WayFailure> {
    contexts_in(&path()).await
}

async fn contexts_in(path: &OsString) -> Result<Contexts, WayFailure> {
    let args = ["kubectl", "config", "view", "-o", CONTEXTS_AS];
    let lines = answers(args.map(Into::into).into(), MARK, path, CONTEXTS).await?;
    let mut found = Contexts::default();
    for line in lines {
        if let Some(name) = line.strip_prefix(CURRENT) {
            found.current = (!name.is_empty()).then(|| name.into());
        } else if let Some(name) = line.strip_prefix("context\t") {
            found.names.push(name.into());
        }
    }
    found.names.sort_unstable();
    Ok(found)
}

/// Those in a cluster: the current one where `context` names none. Many
/// logins may not list them.
pub async fn namespaces(context: Option<&str>) -> Result<Vec<Box<str>>, WayFailure> {
    namespaces_in(context, &path()).await
}

async fn namespaces_in(
    context: Option<&str>,
    path: &OsString,
) -> Result<Vec<Box<str>>, WayFailure> {
    let asked = [
        "kubectl",
        "get",
        "namespaces",
        "--request-timeout=15s",
        "-o",
        NAMES_AS,
    ];
    let args = asked.into_iter().map(Into::into);
    let of = context.map(|context| format!("--context={context}"));
    answers(args.chain(of).collect(), MARK, path, NAMESPACES).await
}

#[cfg(all(test, unix))]
mod tests {
    use sequelizer_engine::ConnectProblem;

    use super::*;
    use crate::helper::tests::standing_in;

    #[tokio::test]
    async fn contexts_are_read_and_what_else_is_said_is_not_one() {
        let (folder, path) = standing_in(
            "contexts",
            "echo 'W1228 a warning' >&2; printf 'sequelizer:context\\tstaging\\nsequelizer:context\\tprod eu\\nsequelizer:current\\tstaging\\n'",
        )
        .unwrap();
        let found = contexts_in(&path).await.unwrap();
        assert_eq!(found.names, ["prod eu".into(), "staging".into()]);
        assert_eq!(found.current.as_deref(), Some("staging"));
        std::fs::remove_dir_all(folder).unwrap();
        // Nobody set one up yet.
        let (folder, path) = standing_in("none", "printf 'sequelizer:current\\t\\n'").unwrap();
        assert_eq!(contexts_in(&path).await.unwrap(), Contexts::default());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_cluster_that_lists_no_namespaces_says_why() {
        let (folder, path) = standing_in(
            "forbidden",
            "echo 'Error from server (Forbidden): namespaces is forbidden' >&2; exit 1",
        )
        .unwrap();
        let why = namespaces_in(Some("eu"), &path).await.unwrap_err();
        assert_eq!(why.problem, ConnectProblem::HelperFailed);
        assert!(why.message.contains("namespaces is forbidden"), "{why:?}");
        std::fs::remove_dir_all(folder).unwrap();
        // The context is one argument, whatever is in its name.
        let (folder, path) =
            standing_in("named", "for last; do :; done; echo \"sequelizer:$last\"").unwrap();
        let found = namespaces_in(Some("me@eu --all"), &path).await.unwrap();
        assert_eq!(found, ["--context=me@eu --all".into()]);
        std::fs::remove_dir_all(folder).unwrap();
        let nowhere = OsString::from("/nowhere");
        let why = namespaces_in(None, &nowhere).await.unwrap_err();
        assert_eq!(why.problem, ConnectProblem::HelperMissing);
    }
}
