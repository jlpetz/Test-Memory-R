/// Console renderer implementation using existing table.rs and terminal output
use std::fmt::Write as _;

use tmr::frontend::{ColumnAlignment, Renderer, Reporter, TableData};

use crate::Result;
use crate::table::{Alignment, TableBuilder, TableLayout};

#[cfg(test)]
pub(crate) mod tests; // the Reporter's goldens, and the fixtures the setup goldens share

/// The console's reporter: the engine's reports, rendered as the console shows them
pub fn create_console_reporter() -> Reporter<ConsoleRenderer> {
    Reporter::new(ConsoleRenderer::new())
}

/// Console renderer for terminal output. It renders into its text, which whoever asked for the report prints (TODO 29): the CLI writes a
/// report in one piece with the lines around it, so no log line lands inside it. Its colours and bold only when stdout is a console
/// (`console::is_console`): a redirected stdout gets none, nor does the window's transcript (`transcript`), whose process never sets the
/// flag.
pub struct ConsoleRenderer {
    text: String,
}

impl Default for ConsoleRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl ConsoleRenderer {
    pub fn new() -> Self {
        Self { text: String::new() }
    }

    /// What it rendered, as the console shows it
    pub fn into_text(self) -> String {
        self.text
    }

    /// Get ANSI color code for different message types, none when stdout isn't a console
    fn get_color_code(&self, msg_type: MessageType) -> &'static str {
        if !crate::console::is_console() {
            return "";
        }

        match msg_type {
            MessageType::Info => "\x1b[36m",    // Cyan
            MessageType::Success => "\x1b[32m", // Green
            MessageType::Warning => "\x1b[33m", // Yellow
            MessageType::Error => "\x1b[31m",   // Red
            MessageType::Heading => "\x1b[1m",  // Bold
        }
    }

    fn reset_color(&self) -> &'static str {
        if crate::console::is_console() { "\x1b[0m" } else { "" }
    }
}

enum MessageType {
    Info,
    Success,
    Warning,
    Error,
    Heading,
}

/// Append the console's table under its title.
pub fn write_table_body(out: &mut String, table: &TableData) -> std::fmt::Result {
    write_table_with_layout(out, table, TableLayout::Console)
}

/// Append the same headings, alignments, values and footer using the output surface's layout.
pub fn write_table_with_layout(out: &mut String, table: &TableData, layout: TableLayout) -> std::fmt::Result {
    let mut builder = TableBuilder::new();
    for header in &table.headers {
        let alignment = match header.alignment {
            ColumnAlignment::Left | ColumnAlignment::FixedWidth => Alignment::Left,
            ColumnAlignment::Center => Alignment::Center,
            ColumnAlignment::Right => Alignment::Right,
        };
        builder = builder.add_header(&header.text, alignment);
    }
    for row in &table.rows {
        builder = builder.add_row(row.clone());
    }
    builder.write_with_layout(out, layout)?;
    if let Some(footer) = &table.footer {
        writeln!(out, "{footer}")?;
    }
    Ok(())
}

impl Renderer for ConsoleRenderer {
    fn render_table(&mut self, table: &TableData) -> Result<()> {
        // Print title if present (with newline separation)
        if let Some(title) = &table.title {
            writeln!(self.text, "{}📊 {}{}", self.get_color_code(MessageType::Heading), title, self.reset_color())?;
        }

        write_table_body(&mut self.text, table)?;
        Ok(())
    }

    fn render_heading(&mut self, text: &str) -> Result<()> {
        writeln!(self.text, "\n{}🔍 {}{}", self.get_color_code(MessageType::Heading), text, self.reset_color())?;
        writeln!(self.text, "{}", "═".repeat(80))?;
        Ok(())
    }

    fn render_text(&mut self, text: &str) -> Result<()> {
        writeln!(self.text, "{}", text)?;
        Ok(())
    }

    fn render_info(&mut self, text: &str) -> Result<()> {
        writeln!(self.text, "{}ℹ️  {}{}", self.get_color_code(MessageType::Info), text, self.reset_color())?;
        Ok(())
    }

    fn render_warning(&mut self, text: &str) -> Result<()> {
        writeln!(self.text, "{}⚠️  {}{}", self.get_color_code(MessageType::Warning), text, self.reset_color())?;
        Ok(())
    }

    fn render_error(&mut self, text: &str) -> Result<()> {
        writeln!(self.text, "{}❌ {}{}", self.get_color_code(MessageType::Error), text, self.reset_color())?;
        Ok(())
    }

    fn render_success(&mut self, text: &str) -> Result<()> {
        writeln!(self.text, "{}✅ {}{}", self.get_color_code(MessageType::Success), text, self.reset_color())?;
        Ok(())
    }

    fn render_separator(&mut self) -> Result<()> {
        writeln!(self.text, "\n{}", "=".repeat(80))?;
        Ok(())
    }
}
