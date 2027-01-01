use crate::token::Span;

/// A compiler error with a location and an optional hint.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub message: String,
    pub span: Span,
    pub help: Option<String>,
    /// Earlier declaration in this source, when known.
    pub related: Option<Span>,
    /// Exact replacement for the primary span. Never applied implicitly.
    pub replacement: Option<&'static str>,
}

impl Diagnostic {
    pub fn error(message: impl Into<String>, span: Span) -> Self {
        Diagnostic { message: message.into(), span, help: None, related: None, replacement: None }
    }

    pub fn with_replacement(mut self, text: &'static str) -> Self {
        self.replacement = Some(text);
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Formats the error with the source line and a caret under the problem:
    ///
    /// ```text
    /// error: Gale uses `==` for equality. There is no `===`.
    ///  --> main.gl:3:9
    ///   |
    /// 3 |   if (a === b) {}
    ///   |         ^^^
    /// ```
    pub fn render(&self, file: &str, src: &str) -> String {
        let start = (self.span.start as usize).min(src.len());
        let end = (self.span.end as usize).clamp(start, src.len());
        let line_start = src[..start].rfind('\n').map_or(0, |i| i + 1);
        let line_end = src[start..].find('\n').map_or(src.len(), |i| start + i);
        let line_no = src[..start].matches('\n').count() + 1;
        let col = src[line_start..start].chars().count() + 1;
        let width = src[start..end.min(line_end)].chars().count().max(1);

        let gutter = line_no.to_string().len();
        let pad = " ".repeat(gutter);
        let mut out = format!(
            "error: {}\n{pad}--> {file}:{line_no}:{col}\n{pad} |\n{line_no} | {}\n{pad} | {}{}",
            self.message,
            &src[line_start..line_end],
            " ".repeat(col - 1),
            "^".repeat(width),
        );
        if let Some(help) = &self.help {
            out.push_str(&format!("\n{pad} = help: {help}"));
        }
        out
    }
}
