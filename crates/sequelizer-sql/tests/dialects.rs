//! What every dialect must do.

use sequelizer_sql::{Dialect, LineState, line_tokens, statements, tokens};

/// Helpers, test-only.
#[cfg(test)]
mod help {
    /// Text from a small deterministic generator, heavy on the characters that
    /// start or end tokens, with multi-byte characters mixed in.
    pub fn noise(seed: u64, len: usize) -> String {
        const POOL: &[char] = &[
            '\'',
            '"',
            '`',
            '[',
            ']',
            '$',
            '?',
            ':',
            '@',
            '/',
            '*',
            '-',
            '+',
            '<',
            '>',
            '=',
            '!',
            '|',
            '&',
            '~',
            '^',
            '#',
            '%',
            '.',
            ',',
            ';',
            '(',
            ')',
            '\\',
            '\n',
            ' ',
            '\t',
            '0',
            '1',
            '9',
            'e',
            'E',
            'x',
            'X',
            'b',
            'u',
            'U',
            'a',
            'z',
            '_',
            'é',
            '€',
            '\u{1F600}',
            '\u{0}',
        ];
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let pick = usize::try_from(state >> 33).unwrap() % POOL.len();
                POOL[pick]
            })
            .collect()
    }
}

use help::noise;

#[test]
fn every_dialect_covers_every_byte_once_on_any_input() {
    for dialect in Dialect::ALL {
        for seed in 0..400 {
            let text = noise(seed, 1 + usize::try_from(seed).unwrap() % 200);
            let mut at = 0;
            for token in tokens(dialect, &text) {
                assert_eq!(token.range.start, at, "{dialect:?} {text:?}");
                assert!(token.range.end > at);
                assert!(text.is_char_boundary(token.range.end));
                at = token.range.end;
            }
            assert_eq!(at, text.len(), "{dialect:?} {text:?}");
            // Line by line, carrying the state, never panics either.
            let mut state = LineState::Normal;
            for line in text.split('\n') {
                let (list, next) = line_tokens(dialect, line, &state);
                assert_eq!(
                    list.iter().map(|t| t.range.len()).sum::<usize>(),
                    line.len()
                );
                state = next;
            }
            for range in statements(dialect, &text) {
                assert!(text.get(range).is_some());
            }
        }
    }
}
