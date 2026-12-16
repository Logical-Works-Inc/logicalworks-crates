//! Single-word bit-parallel Glushkov/Thompson NFA for glob matching.
//!
//! Patterns whose non-literal middle requires at most 63 NFA transitions fit
//! into one `u64` state register: each input scalar updates every active state
//! with a few word operations, no stack-array zeroing and no heap allocation.
//! Work grows linearly with the input, as
//! `each_transition_has_linear_measured_work_for_n_2n_4n` measures, and the
//! Unicode-scalar semantics are the rolling-row DP fallback's.

use super::{Token, Work, class_contains};

/// The anchored fast path one compiled pattern carries: its leading and
/// trailing literal runs, and a [`BitNfa`] for the tokens between them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FastPath {
    /// The literal run the path must start with.
    prefix: String,
    /// The literal run the path must end with, after the prefix.
    suffix: String,
    /// Whether every token is a literal, so the prefix is the whole pattern.
    pure_literal: bool,
    /// The middle's one-word NFA, or `None` past 63 states.
    pub(super) bit_nfa: Option<BitNfa>,
}

/// The scalars of the literal tokens `tokens` starts with, in its order.
fn leading_literals<'token>(
    tokens: impl Iterator<Item = &'token Token>,
) -> impl Iterator<Item = char> {
    tokens.map_while(|token| match *token {
        Token::Literal(scalar) => Some(scalar),
        Token::Question
        | Token::Star
        | Token::DoubleStar
        | Token::DoubleStarSlash
        | Token::SlashDoubleStar
        | Token::SlashDoubleStarSlash
        | Token::Class { .. } => None,
    })
}

impl FastPath {
    /// Splits `tokens` into its literal prefix, literal suffix and middle.
    pub(super) fn compile(tokens: &[Token]) -> Self {
        let prefix: String = leading_literals(tokens.iter()).collect();
        let prefix_len = prefix.chars().count();
        let pure_literal = prefix_len == tokens.len();
        // A pattern with one non-literal token keeps the suffix run apart
        // from the prefix run, so reading back from the end stops in time.
        let suffix_reversed: Vec<char> = if pure_literal {
            Vec::new()
        } else {
            leading_literals(tokens.iter().rev()).collect()
        };
        let middle_end = tokens.len().saturating_sub(suffix_reversed.len());
        Self {
            prefix,
            suffix: suffix_reversed.into_iter().rev().collect(),
            pure_literal,
            bit_nfa: if pure_literal {
                None
            } else {
                BitNfa::compile(tokens, prefix_len, middle_end)
            },
        }
    }

    /// Answers `path` from the anchors and the NFA, or `None` when the middle
    /// is past one word and the rolling rows must answer.
    #[inline]
    pub(super) fn matches(&self, path: &str, tokens: &[Token], work: &mut Work) -> Option<bool> {
        let Some(after_prefix) = path.strip_prefix(self.prefix.as_str()) else {
            work.reset();
            return Some(false);
        };
        if self.pure_literal {
            work.reset();
            return Some(after_prefix.is_empty());
        }
        let Some(middle) = after_prefix.strip_suffix(self.suffix.as_str()) else {
            work.reset();
            return Some(false);
        };
        let nfa = self.bit_nfa.as_ref()?;
        Some(nfa.is_match(middle, tokens, work))
    }
}

/// Bit-parallel NFA compiled for a pattern middle that fits in one 64-bit word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BitNfa {
    /// Initial active state bitmask after epsilon closure of state 0.
    start_mask: u64,
    /// Bit identifying the accepting state (`1 << accept_state`).
    accept_bit: u64,
    /// States that self-loop on any Unicode scalar (`**`, `**/`, `/**`, `/**/`).
    any_self: u64,
    /// States that self-loop on any scalar other than `/` (`*`).
    non_slash_self: u64,
    /// States that advance by 1 on any scalar other than `/` (`?`).
    non_slash_step: u64,
    /// States that advance by 1 on `/` (literal `/`, `/**`, `**/`, `/**/`).
    slash_step1: u64,
    /// States that advance by 2 on `/` (`/**/` matching a single `/`).
    slash_step2: u64,
    /// States with an epsilon transition to `state + 1`.
    eps_step1: u64,
    /// States with an epsilon transition to `state + 2`.
    eps_step2: u64,
    /// Union of state bits that require per-scalar literal or class checks.
    check_mask: u64,
    /// Non-slash literal checks: `(state_bit, expected_scalar)`.
    literals: Vec<(u64, char)>,
    /// Character class checks: `(state_bit, index_into_pattern_tokens)`.
    classes: Vec<(u64, usize)>,
}

impl BitNfa {
    /// Compiles `tokens[middle_start..middle_end]` into a single-word bit NFA,
    /// or returns `None` when the middle requires more than 63 transitions
    /// (so `accept_state` would exceed bit 63).
    pub(super) fn compile(
        tokens: &[Token],
        middle_start: usize,
        middle_end: usize,
    ) -> Option<Self> {
        let middle = tokens.get(middle_start..middle_end)?;
        let mut state_index = 0_u32;
        let mut any_self = 0_u64;
        let mut non_slash_self = 0_u64;
        let mut non_slash_step = 0_u64;
        let mut slash_step1 = 0_u64;
        let mut slash_step2 = 0_u64;
        let mut eps_step1 = 0_u64;
        let mut eps_step2 = 0_u64;
        let mut check_mask = 0_u64;
        let mut literals = Vec::new();
        let mut classes = Vec::new();

        for (offset, token) in middle.iter().enumerate() {
            let needed: u32 = match *token {
                Token::DoubleStarSlash | Token::SlashDoubleStar | Token::SlashDoubleStarSlash => 2,
                Token::Literal(_)
                | Token::Question
                | Token::Star
                | Token::DoubleStar
                | Token::Class { .. } => 1,
            };
            if state_index.saturating_add(needed) >= 64 {
                return None;
            }
            let first_bit = 1_u64 << state_index;
            match *token {
                Token::Literal('/') => {
                    slash_step1 |= first_bit;
                }
                Token::Literal(expected) => {
                    check_mask |= first_bit;
                    literals.push((first_bit, expected));
                }
                Token::Question => {
                    non_slash_step |= first_bit;
                }
                Token::Class { .. } => {
                    check_mask |= first_bit;
                    classes.push((first_bit, middle_start.saturating_add(offset)));
                }
                Token::Star => {
                    eps_step1 |= first_bit;
                    non_slash_self |= first_bit;
                }
                Token::DoubleStar => {
                    eps_step1 |= first_bit;
                    any_self |= first_bit;
                }
                Token::DoubleStarSlash => {
                    let second_bit = 1_u64 << state_index.saturating_add(1);
                    eps_step1 |= first_bit;
                    eps_step2 |= first_bit;
                    any_self |= second_bit;
                    slash_step1 |= second_bit;
                }
                Token::SlashDoubleStar => {
                    let second_bit = 1_u64 << state_index.saturating_add(1);
                    eps_step2 |= first_bit;
                    slash_step1 |= first_bit;
                    eps_step1 |= second_bit;
                    any_self |= second_bit;
                }
                Token::SlashDoubleStarSlash => {
                    let second_bit = 1_u64 << state_index.saturating_add(1);
                    slash_step1 |= first_bit;
                    slash_step2 |= first_bit;
                    any_self |= second_bit;
                    slash_step1 |= second_bit;
                }
            }
            state_index = state_index.saturating_add(needed);
        }

        let mut nfa = Self {
            start_mask: 1_u64,
            accept_bit: 1_u64 << state_index,
            any_self,
            non_slash_self,
            non_slash_step,
            slash_step1,
            slash_step2,
            eps_step1,
            eps_step2,
            check_mask,
            literals,
            classes,
        };
        nfa.start_mask = nfa.close_epsilon(1_u64);
        Some(nfa)
    }

    /// Computes the forward epsilon closure of `state` in register arithmetic.
    #[inline]
    fn close_epsilon(&self, mut state: u64) -> u64 {
        if (self.eps_step1 | self.eps_step2) == 0 {
            return state;
        }
        loop {
            let expanded =
                state | ((state & self.eps_step1) << 1) | ((state & self.eps_step2) << 2);
            if expanded == state {
                return state;
            }
            state = expanded;
        }
    }

    /// Advances all active NFA states by one Unicode scalar `scalar`.
    #[inline]
    fn step(&self, state: u64, scalar: char, tokens: &[Token], work: &mut Work) -> u64 {
        work.transition_step();
        let next = if scalar == '/' {
            (state & self.any_self)
                | ((state & self.slash_step1) << 1)
                | ((state & self.slash_step2) << 2)
        } else {
            let mut advanced = (state & (self.any_self | self.non_slash_self))
                | ((state & self.non_slash_step) << 1);
            if (state & self.check_mask) != 0 {
                for &(bit, expected) in &self.literals {
                    if (state & bit) != 0 && scalar == expected {
                        advanced |= bit << 1;
                    }
                }
                for &(bit, token_index) in &self.classes {
                    if (state & bit) != 0
                        && let Some(token) = tokens.get(token_index)
                        && let Token::Class {
                            ref ranges,
                            negated,
                        } = *token
                    {
                        let member = class_contains(ranges, scalar, work);
                        if member != negated {
                            advanced |= bit << 1;
                        }
                    }
                }
            }
            advanced
        };
        self.close_epsilon(next)
    }

    /// Matches `middle_path` against this compiled bit NFA in one linear pass.
    pub(super) fn is_match(&self, middle_path: &str, tokens: &[Token], work: &mut Work) -> bool {
        work.reset();
        let mut state = self.start_mask;
        if middle_path.is_ascii() {
            for &byte in middle_path.as_bytes() {
                state = self.step(state, char::from(byte), tokens, work);
                if state == 0 {
                    return false;
                }
            }
        } else {
            for scalar in middle_path.chars() {
                state = self.step(state, scalar, tokens, work);
                if state == 0 {
                    return false;
                }
            }
        }
        (state & self.accept_bit) != 0
    }
}
