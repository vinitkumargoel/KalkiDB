//! Cuts text into the words that are searched for, as the analyzers of Lucene do.
use crate::language::stem::{LANGUAGES, Stemmer};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Analyzer {
    Standard,
    Simple,
    Whitespace,
    Keyword,
    /// Words cut to their stem, by the place of the language in LANGUAGES.
    Language(usize),
}
/// The words that lucene.english leaves out.
const COMMON: [&str; 33] = ["a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "if", "in", "into", "is", "it", "no", "not", "of", "on", "or", "such", "that", "the", "their", "then", "there", "these", "they", "this", "to", "was", "will", "with"];

/// A word as it is searched for, its place among the words, and where it is in the text.
pub struct Token {
    pub word: String,
    pub place: u32,
    pub from: usize,
    pub to: usize,
}

impl Analyzer {
    pub fn named(name: &str) -> Option<Analyzer> {
        Some(match name {
            "lucene.standard" => Analyzer::Standard,
            "lucene.simple" => Analyzer::Simple,
            "lucene.whitespace" => Analyzer::Whitespace,
            "lucene.keyword" => Analyzer::Keyword,
            n => {
                let language = n.strip_prefix("lucene.")?;
                Analyzer::Language(LANGUAGES.iter().position(|l| *l == language && *l != "porter")?)
            }
        })
    }
    pub fn tokens(self, text: &str) -> Vec<Token> {
        if self == Analyzer::Keyword {
            return vec![Token { word: text.to_string(), place: 0, from: 0, to: text.len() }];
        }
        let mut stemmer = match self {
            Analyzer::Language(l) => Some(Stemmer::new(l)),
            _ => None,
        };
        let english = matches!(self, Analyzer::Language(l) if LANGUAGES[l] == "english");
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let inside = |i: usize| {
            let c = chars[i].1;
            match self {
                Analyzer::Whitespace => !c.is_whitespace(),
                Analyzer::Simple => c.is_alphabetic(),
                // an apostrophe or a point between letters or digits keeps a word together, as in "don't" and "3.14"
                _ => c.is_alphanumeric() || c == '_' || matches!(c, '\'' | '’' | '.') && i > 0 && chars[i - 1].1.is_alphanumeric() && chars.get(i + 1).is_some_and(|n| n.1.is_alphanumeric()),
            }
        };
        let (mut out, mut place, mut i) = (vec![], 0, 0);
        while i < chars.len() {
            // Chinese and Japanese are written without spaces: each sign is a word
            let alone = self != Analyzer::Whitespace && is_ideograph(chars[i].1);
            if !alone && !inside(i) {
                i += 1;
                continue;
            }
            let start = i;
            i += 1;
            while !alone && i < chars.len() && inside(i) && !(self != Analyzer::Whitespace && is_ideograph(chars[i].1)) {
                i += 1;
            }
            let (from, to) = (chars[start].0, chars.get(i).map_or(text.len(), |c| c.0));
            let mut word = if self == Analyzer::Whitespace { text[from..to].to_string() } else { text[from..to].to_lowercase() };
            if english && COMMON.contains(&word.as_str()) {
                place += 1;
                continue;
            }
            if let Some(s) = &mut stemmer {
                let cut = s.stem(&word).to_string();
                if !cut.is_empty() {
                    word = cut;
                }
            }
            out.push(Token { word, place, from, to });
            place += 1;
        }
        out
    }
    /// The words alone.
    pub fn words(self, text: &str) -> Vec<String> {
        self.tokens(text).into_iter().map(|t| t.word).collect()
    }
}
fn is_ideograph(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}
/// Letters without the marks over them, for the ones of Latin script.
pub fn fold(word: &str) -> String {
    word.chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => 'i',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => 'u',
            'ý' | 'ÿ' => 'y',
            'ś' | 'š' | 'ş' => 's',
            'ź' | 'ż' | 'ž' => 'z',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyzers() {
        assert_eq!(Analyzer::Standard.words("Don't stop: 3.14 cafés!"), ["don't", "stop", "3.14", "cafés"]);
        assert_eq!(Analyzer::Simple.words("ab1cd e"), ["ab", "cd", "e"]);
        assert_eq!(Analyzer::Whitespace.words("A-b C"), ["A-b", "C"]);
        assert_eq!(Analyzer::named("lucene.english").unwrap().words("the running dogs"), ["run", "dog"]);
        assert_eq!(Analyzer::named("lucene.porter"), None);
    }
}
