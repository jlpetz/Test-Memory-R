pub struct TableBuilder {
    headers: Vec<(String, Alignment)>,
    rows: Vec<Vec<String>>,
    separator_char: char,
    min_column_width: usize,
}

#[derive(Clone, Copy)]
pub enum Alignment {
    Left,
    Right,
    Center,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TableLayout {
    Console,
    Compact,
}

impl Default for TableBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl TableBuilder {
    pub fn new() -> Self {
        Self { headers: Vec::new(), rows: Vec::new(), separator_char: '-', min_column_width: 10 }
    }

    pub fn add_header(mut self, header: &str, alignment: Alignment) -> Self {
        self.headers.push((header.to_string(), alignment));
        self
    }

    pub fn add_row(mut self, row: Vec<String>) -> Self {
        self.rows.push(row);
        self
    }

    /// Writes the table as the console shows it: a rule, the headers, a rule, the rows, a rule. Nothing when it has no headers.
    pub fn write_to(&self, out: &mut impl std::fmt::Write) -> std::fmt::Result {
        self.write_with_layout(out, TableLayout::Console)
    }

    pub fn write_with_layout(&self, out: &mut impl std::fmt::Write, layout: TableLayout) -> std::fmt::Result {
        if self.headers.is_empty() {
            return Ok(());
        }

        // Console transcripts retain their historic byte-based padding. The GUI sizes columns to the actual characters in the data.
        let width = |s: &str| match layout {
            TableLayout::Console => s.len().max(self.min_column_width),
            TableLayout::Compact => s.chars().count(),
        };
        let mut widths: Vec<_> = self.headers.iter().map(|(header, _)| width(header)).collect();
        for row in &self.rows {
            for (column, cell) in widths.iter_mut().zip(row) {
                *column = (*column).max(width(cell));
            }
        }

        let console = layout == TableLayout::Console;
        let gaps = if console { widths.len() } else { widths.len() - 1 };
        let rule = self.separator_char.to_string().repeat(widths.iter().sum::<usize>() + 2 * gaps);
        if console {
            writeln!(out, "{rule}")?;
        }
        let mut line = String::new();
        let write_cell = |line: &mut String, text: &str, column: usize| {
            use std::fmt::Write as _;
            let width = widths[column];
            match self.headers[column].1 {
                Alignment::Left => write!(line, "{text:<width$}  "),
                Alignment::Right => write!(line, "{text:>width$}  "),
                Alignment::Center => write!(line, "{text:^width$}  "),
            }
        };
        for (i, (header, _)) in self.headers.iter().enumerate() {
            write_cell(&mut line, header, i)?;
        }
        writeln!(out, "{}", if console { &line } else { line.trim_end() })?;
        writeln!(out, "{rule}")?;
        for row in &self.rows {
            line.clear();
            for (i, cell) in row.iter().take(widths.len()).enumerate() {
                write_cell(&mut line, cell, i)?;
            }
            writeln!(out, "{}", if console { &line } else { line.trim_end() })?;
        }

        if console {
            writeln!(out, "{rule}")?;
        }
        Ok(())
    }

    // Alternative: return as string for logging - use format!("{}", table) via Display trait
}

impl std::fmt::Display for TableBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.headers.is_empty() {
            return Ok(());
        }

        // Calculate column widths
        let mut widths: Vec<usize> = self.headers.iter().map(|(h, _)| h.len().max(self.min_column_width)).collect();

        // Adjust widths based on row content
        for row in &self.rows {
            for (i, cell) in row.iter().enumerate() {
                if let Some(width) = widths.get_mut(i) {
                    *width = (*width).max(cell.len());
                }
            }
        }

        let total_width = widths.iter().sum::<usize>() + widths.len() * 3 + 1;

        // Top border
        writeln!(f, "{}", self.separator_char.to_string().repeat(total_width))?;

        // Headers
        write!(f, "|")?;
        for ((header, align), &width) in self.headers.iter().zip(&widths) {
            write!(f, " ")?;
            match align {
                Alignment::Left => write!(f, "{:<width$}", header, width = width)?,
                Alignment::Right => write!(f, "{:>width$}", header, width = width)?,
                Alignment::Center => {
                    let padding = width.saturating_sub(header.len());
                    let left_pad = padding / 2;
                    let right_pad = padding - left_pad;
                    write!(f, "{}{}{}", " ".repeat(left_pad), header, " ".repeat(right_pad))?;
                }
            }
            write!(f, " |")?;
        }
        writeln!(f)?;

        // Header separator
        writeln!(f, "{}", self.separator_char.to_string().repeat(total_width))?;

        // Rows
        for row in &self.rows {
            write!(f, "|")?;
            for (i, (cell, &width)) in row.iter().zip(&widths).enumerate() {
                write!(f, " ")?;
                if let Some((_, align)) = self.headers.get(i) {
                    match align {
                        Alignment::Left => write!(f, "{:<width$}", cell, width = width)?,
                        Alignment::Right => write!(f, "{:>width$}", cell, width = width)?,
                        Alignment::Center => {
                            let padding = width.saturating_sub(cell.len());
                            let left_pad = padding / 2;
                            let right_pad = padding - left_pad;
                            write!(f, "{}{}{}", " ".repeat(left_pad), cell, " ".repeat(right_pad))?;
                        }
                    }
                } else {
                    write!(f, "{:<width$}", cell, width = width)?;
                }
                write!(f, " |")?;
            }
            writeln!(f)?;
        }

        // Final separator
        writeln!(f, "{}", self.separator_char.to_string().repeat(total_width))?;

        Ok(())
    }
}
