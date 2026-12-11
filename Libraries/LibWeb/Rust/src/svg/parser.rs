/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use smallvec::SmallVec;

use crate::css::css_tokenizer::NumberSyntax;
pub(super) use crate::css::css_tokenizer::TokenizerInput as Input;

pub(super) struct Parser<'a> {
    input: Input<'a>,
    position: usize,
}

impl<'a> Parser<'a> {
    pub(super) fn new(input: Input<'a>) -> Self {
        Self { input, position: 0 }
    }

    pub(super) fn done(&self) -> bool {
        self.position >= self.input.len()
    }

    pub(super) fn current_ascii(&self) -> Option<u8> {
        if self.done() { None } else { self.ascii_at(0) }
    }

    pub(super) fn current(&self) -> Option<u16> {
        (!self.done()).then(|| self.input.code_unit_at(self.position))
    }

    pub(super) fn ascii_at(&self, offset: usize) -> Option<u8> {
        let index = self.position.checked_add(offset)?;
        if index >= self.input.len() {
            return None;
        }
        u8::try_from(self.input.code_unit_at(index)).ok()
    }

    pub(super) fn consume(&mut self) -> u16 {
        let unit = self.input.code_unit_at(self.position);
        self.position += 1;
        unit
    }

    pub(super) fn consume_specific(&mut self, expected: &[u8]) -> bool {
        if expected
            .iter()
            .enumerate()
            .all(|(offset, expected)| self.ascii_at(offset) == Some(*expected))
        {
            self.position += expected.len();
            true
        } else {
            false
        }
    }

    pub(super) fn parse_whitespace(&mut self) {
        while self.current_ascii().is_some_and(is_whitespace) {
            self.consume();
        }
    }

    pub(super) fn parse_optional_comma_whitespace(&mut self) {
        if !self.matches_comma_whitespace() {
            return;
        }
        if self.current_ascii() == Some(b',') {
            self.consume();
            self.parse_whitespace();
        } else {
            self.parse_whitespace();
            if self.current_ascii() == Some(b',') {
                self.consume();
            }
            self.parse_whitespace();
        }
    }

    pub(super) fn parse_number(&mut self) -> Result<f32, ()> {
        self.parse_number_with_syntax(NumberSyntax::SvgPath)
    }

    // https://svgwg.org/svg2-draft/types.html#syntax
    pub(super) fn parse_css_number(&mut self) -> Result<f32, ()> {
        self.parse_number_with_syntax(NumberSyntax::Css)
    }

    fn parse_number_with_syntax(&mut self, syntax: NumberSyntax) -> Result<f32, ()> {
        let input = self.input.slice(self.position..self.input.len());
        let (value, _, length) = input.number_prefix(syntax, |integer| integer as f32).ok_or(())?;
        self.position += length;
        Ok(value)
    }

    pub(super) fn parse_integer(&mut self) -> Result<i32, ()> {
        let start = self.position;
        if matches!(self.current_ascii(), Some(b'+' | b'-')) {
            self.consume();
        }
        let digits_start = self.position;
        while self.current_ascii().is_some_and(|unit| unit.is_ascii_digit()) {
            self.consume();
        }
        if self.position == digits_start {
            return Err(());
        }
        let integer = self.ascii_range(start, self.position)?;
        std::str::from_utf8(&integer)
            .map_err(|_| ())?
            .parse::<i32>()
            .map_err(|_| ())
    }

    pub(super) fn matches_comma_whitespace(&self) -> bool {
        self.current_ascii()
            .is_some_and(|unit| unit == b',' || is_whitespace(unit))
    }

    fn ascii_range(&self, start: usize, end: usize) -> Result<SmallVec<[u8; 32]>, ()> {
        let mut bytes = SmallVec::with_capacity(end - start);
        for index in start..end {
            bytes.push(u8::try_from(self.input.code_unit_at(index)).map_err(|_| ())?);
        }
        Ok(bytes)
    }
}

fn is_whitespace(unit: u8) -> bool {
    matches!(unit, b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}
