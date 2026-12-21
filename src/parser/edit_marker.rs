//! The explicit parameter marker `edit` (0.50.0, `docs/language-guide/edit-parameters.md`).
//!
//! `fn bump(edit n: int)` declares that `bump` changes its caller's variable; the call says so too: `bump(edit a)`.
//! `edit` is a contextual word. It is the marker only where it is followed, on the same line, by a name (or `self`
//! in an argument); everywhere else it stays an ordinary identifier (`edit(a)`, `edit - a`, `edit: int`, `f(edit)`).
//!
//! A marked parameter is recorded as `OwnershipHint::Mut` on its plain declared type (the mode the engines give a
//! parameter lent for change). A marked argument is recorded as `Unary { MutRef }` located at the marker, and the
//! marker's position is kept in [`Parser::edit_markers`] so `wj check` can tell `edit a` from the old `&mut a`
//! (WJ0218). Whether the marked expression is a place is `wj check`'s question too, so the message is the same in
//! `check`, `run` and `build`.

use crate::lexer::Token;
use crate::parser::ast::*;
use crate::parser_impl::Parser;

/// The marker word.
pub const EDIT: &str = "edit";

impl Parser {
    fn token_line(&self, offset: usize) -> Option<usize> {
        self.tokens.get(self.position + offset).map(|t| t.line)
    }

    /// The current token is the word `edit` and the next one starts, on the same line, what the marker may mark.
    fn edit_followed_by(&self, follows: impl Fn(&Token) -> bool) -> bool {
        matches!(self.current_token(), Token::Ident(w) if w == EDIT)
            && self.peek(1).is_some_and(follows)
            && self.token_line(0) == self.token_line(1)
    }

    /// `edit` marks this argument: `f(edit a)`, `f(edit self.n)`, `f(x: edit a)`, `f(edit edit)`.
    pub(in crate::parser) fn at_edit_argument(&self) -> bool {
        self.edit_followed_by(|t| matches!(t, Token::Ident(_) | Token::Self_))
    }

    /// Parse a marked argument: the marker, then the place (any expression; `wj check` requires a place).
    pub(in crate::parser) fn parse_edit_argument(
        &mut self,
    ) -> Result<&'static Expression<'static>, String> {
        let location = self.current_location();
        // a speculative parse may read the same argument twice
        if let Some(l) = location
            .as_ref()
            .filter(|l| !self.edit_markers.contains(&(l.line, l.column)))
        {
            self.edit_markers.push((l.line, l.column));
        }
        // the marked argument's span runs from the marker (span_log.rs)
        self.span_enter();
        self.advance(); // `edit`
        let operand = self.parse_expression();
        let marked = operand.map(|operand| {
            self.alloc_expr(Expression::Unary {
                op: UnaryOp::MutRef,
                operand,
                location,
            })
        });
        self.span_exit();
        marked
    }

    /// `edit` marks this parameter: `edit x: T`. The forms that are never a marked parameter are errors here
    /// (`edit mut x`, `edit self`, `edit (a, b): T`); `edit: T` is a parameter named `edit`.
    pub(in crate::parser) fn take_edit_parameter_marker(&mut self) -> Result<bool, String> {
        if !self.edit_followed_by(|t| {
            matches!(
                t,
                Token::Ident(_) | Token::Mut | Token::Self_ | Token::LParen | Token::Ampersand
            )
        }) {
            return Ok(false);
        }
        match self.peek(1) {
            Some(Token::Ident(_)) => {
                self.advance();
                Ok(true)
            }
            Some(Token::Mut) => Err(format!(
                "`edit mut` is not a parameter form: write `edit x: T` to change the caller's variable, or `x: T` and `let mut x = x` for a private copy (at {})",
                self.pos_desc()
            )),
            Some(Token::Self_) | Some(Token::Ampersand) => Err(format!(
                "the receiver is never marked: write `self` (whether a method changes `self` is inferred) (at {})",
                self.pos_desc()
            )),
            _ => Err(format!(
                "a pattern parameter cannot be marked `edit`: take a named parameter (`edit p: (int, int)`) and write `p.0 = ..` (at {})",
                self.pos_desc()
            )),
        }
    }

    /// A parameter of a function type: `fn(edit Vec<int>)` is a function that changes its caller's vector. The
    /// marker is carried as the lent-for-change type every engine already reads (`&mut T`), so a function value
    /// matches its type exactly. `fn(edit)` stays a parameter of a type named `edit`.
    pub(in crate::parser) fn parse_function_type_param(&mut self) -> Result<Type, String> {
        if self.edit_followed_by(|t| {
            !matches!(
                t,
                Token::Comma | Token::RParen | Token::Colon | Token::Lt | Token::ColonColon
            )
        }) {
            self.advance();
            return Ok(Type::MutableReference(Box::new(self.parse_type()?)));
        }
        self.parse_type()
    }

    /// `edit` marks this closure parameter: `|edit v: Vec<int>| v.push(2)`, `|edit v| ..`.
    pub(in crate::parser) fn take_edit_closure_marker(&mut self) -> bool {
        let marked = self.edit_followed_by(|t| matches!(t, Token::Ident(_)));
        if marked {
            self.advance();
        }
        marked
    }

    /// Marker positions (line, column) of the `edit` arguments of this parse, for `wj check`.
    pub fn edit_markers(&self) -> &[(usize, usize)] {
        &self.edit_markers
    }
}

/// A declared `edit` parameter: lent for change on its plain declared type (`x: &mut T` is the old spelling, which
/// `wj check` refuses with WJ0218).
pub fn is_edit_parameter(p: &Parameter<'_>) -> bool {
    p.name != "self"
        && p.ownership == OwnershipHint::Mut
        && !matches!(p.type_, Type::MutableReference(_) | Type::Reference(_))
}
