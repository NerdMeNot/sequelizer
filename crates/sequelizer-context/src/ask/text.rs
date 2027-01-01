//! Words as a question and a database's names are compared: case, accents,
//! punctuation and simple plurals set aside.

/// `text` as it is compared: lower case, accents folded, everything but
/// letters and digits a single space, each word singular.
#[must_use]
pub fn normal(text: &str) -> String {
    let flat: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { fold(c) } else { ' ' })
        .collect();
    flat.split_whitespace()
        .map(singular)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The normal words of `text`.
#[must_use]
pub fn words(text: &str) -> Vec<String> {
    normal(text)
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A letter without its accent, for the accents Latin scripts use most.
fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' => 'u',
        'ý' | 'ÿ' => 'y',
        'š' | 'ś' | 'ß' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        'ł' => 'l',
        'ř' => 'r',
        other => other,
    }
}

/// A word without its plural ending: "categories" → "category",
/// "shirts" → "shirt"; "glass", "status" and short words stay.
fn singular(word: &str) -> String {
    if word.chars().count() <= 3 || word.chars().any(|c| c.is_ascii_digit()) {
        return word.to_owned();
    }
    if let Some(stem) = word.strip_suffix("ies") {
        return format!("{stem}y");
    }
    if word.ends_with("ss") || word.ends_with("us") || word.ends_with("is") {
        return word.to_owned();
    }
    word.strip_suffix('s').unwrap_or(word).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_accents_punctuation_and_plurals_are_set_aside() {
        assert_eq!(normal("T-Shirts"), "t shirt");
        assert_eq!(normal("  Café   Crème "), "cafe creme");
        assert_eq!(normal("Categories"), "category");
        assert_eq!(normal("glass status bus"), "glass status bus");
        assert_eq!(normal("Notorious B.I.G."), "notorious b i g");
        assert_eq!(normal("Q4 2026"), "q4 2026");
    }
}
