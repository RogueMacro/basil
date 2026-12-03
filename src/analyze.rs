use std::{
    fmt::{self, Display},
    ops::Range,
    path::Path,
    rc::Rc,
};

use ariadne::{ColorGenerator, Label, Report, ReportKind};

use crate::SourceCache;

pub use ariadne;

pub mod ast;
pub mod lex;
pub mod semantics;

pub type Span = (Rc<Path>, Range<usize>);

#[derive(Debug)]
pub struct Error {
    pub kind: ReportKind<'static>,
    pub code: Option<ErrorCode>,
    pub msg: Option<String>,
    pub notes: Vec<String>,
    pub span: Span,
    pub labels: Vec<ErrorLabel>,
}

impl Error {
    pub fn build<'c>(
        context: &'c mut ErrorContext,
        kind: ReportKind<'static>,
        span: Span,
    ) -> ErrorBuilder<'c> {
        ErrorBuilder {
            context,
            error: Box::new(Error {
                kind,
                code: None,
                msg: None,
                notes: vec![],
                span,
                labels: vec![],
            }),
        }
    }

    pub fn to_report(&self) -> Report<'static, Span> {
        let mut builder = Report::build(self.kind, self.span.clone());

        if let Some(code) = self.code {
            builder = builder.with_code(code);
        }

        if let Some(msg) = &self.msg {
            builder.set_message(msg);
        }

        builder.with_notes(&self.notes);
        builder
            .with_labels(self.labels.iter().map(|l| {
                Label::new(l.span.clone())
                    .with_message(l.msg.clone())
                    .with_color(l.color)
            }))
            .finish()
    }
}

#[derive(Debug)]
pub struct ErrorLabel {
    pub span: Span,
    pub msg: String,
    pub color: ariadne::Color,
}

pub struct ErrorBuilder<'c> {
    context: &'c mut ErrorContext,
    error: Box<Error>,
}

impl<'c> ErrorBuilder<'c> {
    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.error.code = Some(code);
        self
    }

    pub fn with_message(mut self, msg: impl ToString) -> Self {
        self.error.msg = Some(msg.to_string());
        self
    }

    pub fn with_label(mut self, span: Span, msg: impl ToString) -> Self {
        let color = match self.error.kind {
            ReportKind::Error => self.context.color_error(),
            ReportKind::Warning => self.context.color_warning(),
            ReportKind::Advice => self.context.color_advice(),
            ReportKind::Custom(_, color) => color,
        };

        self.error.labels.push(ErrorLabel {
            span,
            msg: msg.to_string(),
            color,
        });

        self
    }

    pub fn with_addition(mut self, span: Span, msg: impl ToString) -> Self {
        self.error.labels.push(ErrorLabel {
            span,
            msg: msg.to_string(),
            color: self.context.color_addition(),
        });

        self
    }

    pub fn with_note(mut self, msg: impl ToString) -> Self {
        self.error.notes.push(msg.to_string());
        self
    }

    pub fn report(self) {
        self.context.errors.push(*self.error);
    }

    pub fn finish(self) -> Box<Error> {
        self.error
    }
}

pub struct ErrorContext {
    color_gen: Option<ColorGenerator>,
    errors: Vec<Error>,
}

impl ErrorContext {
    pub fn new(colorful: bool) -> Self {
        Self {
            color_gen: if colorful {
                Some(ColorGenerator::from_state(
                    [rand::random(), rand::random(), rand::random()],
                    0.5,
                ))
            } else {
                None
            },
            errors: Vec::new(),
        }
    }

    pub fn unexpected_token(&mut self, span: Span, message: impl ToString) -> ErrorBuilder<'_> {
        self.error(span.clone())
            .with_code(ErrorCode::UnexpectedToken)
            .with_message("unexpected token")
            .with_label(span, message)
    }

    pub fn unexpected_eof(&mut self, span: Span) -> ErrorBuilder<'_> {
        self.error(span.clone())
            .with_code(ErrorCode::UnexpectedToken)
            .with_message("unexpected end of file")
            .with_label(span, "why stop here??")
    }

    pub fn error(&mut self, span: Span) -> ErrorBuilder<'_> {
        Error::build(self, ReportKind::Error, span)
    }

    pub fn warn(&mut self, span: Span) -> ErrorBuilder<'_> {
        Error::build(self, ReportKind::Warning, span)
    }

    pub fn report(&mut self, error: Error) {
        self.errors.push(error);
    }

    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn errors(&self) -> &[Error] {
        &self.errors
    }

    pub fn take_errors(&mut self) -> ErrorVec {
        ErrorVec(std::mem::take(&mut self.errors))
    }

    pub(self) fn color_error(&mut self) -> ariadne::Color {
        self.color_gen
            .as_mut()
            .map(|cg| cg.next())
            .unwrap_or(ariadne::Color::BrightRed)
    }

    pub(self) fn color_warning(&mut self) -> ariadne::Color {
        self.color_gen
            .as_mut()
            .map(|cg| cg.next())
            .unwrap_or(ariadne::Color::Yellow)
    }

    pub(self) fn color_advice(&mut self) -> ariadne::Color {
        self.color_gen
            .as_mut()
            .map(|cg| cg.next())
            .unwrap_or(ariadne::Color::Cyan)
    }

    pub(self) fn color_addition(&mut self) -> ariadne::Color {
        self.color_gen
            .as_mut()
            .map(|cg| cg.next())
            .unwrap_or(ariadne::Color::Blue)
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug)]
pub enum ErrorCode {
    MissingSemicolon,
    UnexpectedToken,
}

impl Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "E{:02}", *self as u32)
    }
}

pub struct ErrorVec(pub Vec<Error>);

impl ErrorVec {
    /// Prints all errors to stderr
    pub fn dump(&self, sources: &mut SourceCache) {
        for error in &self.0 {
            error
                .to_report()
                .eprint(&mut *sources)
                .expect("couldn't print error message to stderr");

            eprintln!();
        }
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl From<Error> for ErrorVec {
    fn from(error: Error) -> Self {
        Self(vec![error])
    }
}

impl fmt::Debug for ErrorVec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "failed to compile due to {} errors", self.0.len())
    }
}
