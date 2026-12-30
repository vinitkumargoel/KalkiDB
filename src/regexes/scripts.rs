//! What (*script_run:...) asks: are all characters of a text of one script? Chinese characters may stand with Japanese,
//! Korean or Taiwanese ones, characters that all scripts use with any, and digits have to be from one set.
use crate::regexes::run::char_at;
use crate::types::unicode as uni;
use std::sync::OnceLock;

/// The scripts that a character is used in, a bit for each.
type Used = [u64; 3];

/// What follows from the characters seen so far.
enum Want {
    Anything,
    One(Used),
    /// Chinese characters, and none yet that says which language.
    Han,
    /// One of these.
    With(Used),
}
struct Scripts {
    /// Where the scripts of characters change, in order: the first character, its own script, and all it is used in.
    runs: Vec<(u32, u8, Used)>,
    digits: uni::Points,
    common: [usize; 2],
    unknown: usize,
    han: usize,
    bopomofo: usize,
    hiragana: usize,
    katakana: usize,
    hangul: usize,
}
fn bit(k: usize) -> Used {
    let mut u = [0; 3];
    u[k / 64] = 1 << (k % 64);
    u
}
fn or(a: Used, b: Used) -> Used {
    [a[0] | b[0], a[1] | b[1], a[2] | b[2]]
}
fn and(a: Used, b: Used) -> Used {
    [a[0] & b[0], a[1] & b[1], a[2] & b[2]]
}
fn meet(a: Used, b: Used) -> bool {
    and(a, b) != [0; 3]
}
impl Scripts {
    fn get() -> &'static Scripts {
        static S: OnceLock<Scripts> = OnceLock::new();
        S.get_or_init(|| {
            let id = |n| uni::script_id(n).expect("a script's name");
            let (unknown, common) = (id("unknown"), [id("common"), id("inherited")]);
            // (where, script, is it about use?): each point turns one of them on or off
            let mut turns = vec![];
            for (k, (own, used)) in uni::scripts().enumerate() {
                turns.extend(own.iter().map(|&c| (c, k, false)));
                turns.extend(used.iter().filter(|_| !common.contains(&k)).map(|&c| (c, k, true)));
            }
            turns.sort_unstable();
            let (mut runs, mut own, mut used): (Vec<(u32, u8, Used)>, Used, Used) = (vec![], [0; 3], [0; 3]);
            for t in turns.chunk_by(|a, b| a.0 == b.0) {
                for &(_, k, of_use) in t {
                    let u = if of_use { &mut used } else { &mut own };
                    u[k / 64] ^= 1 << (k % 64);
                }
                let k = own.iter().position(|u| *u != 0).map_or(unknown, |w| w * 64 + own[w].trailing_zeros() as usize);
                runs.push((t[0].0, k as u8, used));
            }
            Scripts { runs, digits: uni::set(uni::DIGIT), common, unknown, han: id("han"), bopomofo: id("bopomofo"), hiragana: id("hiragana"), katakana: id("katakana"), hangul: id("hangul") }
        })
    }
    /// What a character of this script asks of the others, when it says which language it is.
    fn language(&self, script: usize) -> Option<Want> {
        let with = |v: &[usize]| Some(Want::With(v.iter().fold(bit(self.han), |u, &k| or(u, bit(k)))));
        match script {
            k if k == self.han => Some(Want::Han),
            k if k == self.hiragana || k == self.katakana => with(&[self.hiragana, self.katakana]),
            k if k == self.bopomofo => with(&[k]),
            k if k == self.hangul => with(&[k]),
            _ => None,
        }
    }
}
/// As PCRE2 decides it.
pub(super) fn one_script(text: &[u8]) -> bool {
    // a single character is always a run
    let Some((_, second)) = char_at(text, 0) else { return true };
    if second >= text.len() {
        return true;
    }
    let s = Scripts::get();
    let (mut want, mut digits, mut i) = (Want::Anything, None, 0);
    while let Some((c, next)) = char_at(text, i) {
        i = next;
        let c = c as u32;
        let (_, script, used) = s.runs[s.runs.partition_point(|r| r.0 <= c) - 1];
        let script = script as usize;
        if script == s.unknown {
            return false;
        }
        let everywhere = s.common.contains(&script);
        if !everywhere || used != [0; 3] {
            let used = if everywhere { used } else { or(used, bit(script)) };
            match &mut want {
                Want::Anything => want = s.language(script).unwrap_or(Want::One(used)),
                Want::One(all) => {
                    if !meet(*all, used) {
                        return false;
                    }
                    *all = and(*all, used);
                    want = s.language(script).unwrap_or(Want::One(*all));
                }
                Want::With(all) => {
                    if !meet(*all, used) {
                        return false;
                    }
                }
                Want::Han if script == s.han => {}
                Want::Han => {
                    let japanese = or(bit(s.hiragana), bit(s.katakana));
                    let languages = and(used, or(japanese, or(bit(s.bopomofo), bit(s.hangul))));
                    if languages == [0; 3] {
                        return false;
                    }
                    // PCRE2 waits for a character that is in both Japanese scripts, or only in the Taiwanese one
                    if languages == bit(s.bopomofo) || languages == japanese {
                        want = Want::With(or(bit(s.han), languages));
                    }
                }
            }
        }
        let k = s.digits.partition_point(|&p| p <= c);
        if k & 1 == 1 {
            let first = s.digits[k - 1];
            let set = (first, (c - first) / 10);
            if *digits.get_or_insert(set) != set {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::one_script;
    #[test]
    fn scripts_do_not_mix() {
        for (text, want) in [
            ("", true),
            ("abc é 12", true),
            ("\u{430}a", false), // a Cyrillic a before a Latin one
            ("e\u{301}x", true),
            ("漢字かなカナ", true),
            ("한글漢", true),
            ("漢ㄅ", true),
            ("ㄅ漢か", false),
            ("漢a", false),
            ("12\u{663}", false),
            ("\u{1D7CE}\u{1D7D8}", false), // two sets of mathematical digits
            ("\u{378}", true),
            ("\u{378}a", false),
        ] {
            assert_eq!(one_script(text.as_bytes()), want, "{text}");
        }
    }
}
