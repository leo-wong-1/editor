//! Escaping, number formatting, and label text for SVG output. Port of Pele's
//! `src/svg/builder.ts`.

use std::borrow::Cow;

use crate::text::entities::decode;
use crate::text::icons::IconResolver;
use crate::text::label::Label;
use crate::text::measure::BOLD;
use crate::text::measure::ITALIC;
use crate::text::measure::SUB;
use crate::text::measure::SUP;
use crate::text::measure::UNDERLINE;
use crate::util::float::js_round;

/// Whether XML text needs escaping: markup characters, or control characters XML does not allow.
const fn needs_esc(c: char) -> bool {
    matches!(c, '&' | '<' | '>' | '"') || invalid_xml(c)
}

/// Characters XML does not allow, and DEL. Dropping them in [`esc`] can make validated values
/// unsafe, so those reject them instead.
pub(crate) const fn invalid_xml(c: char) -> bool {
    matches!(c, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\x7f' | '\u{fffe}' | '\u{ffff}')
}

/// Escapes text for XML and drops invalid XML characters and DEL.
pub(crate) fn esc(text: &str) -> Cow<'_, str> {
    if !text.contains(needs_esc) {
        return Cow::Borrowed(text);
    }

    let mut out = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if needs_esc(c) => {}
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// For text only read as text; entity codes are decoded first. Checked values (styles, colors,
/// URLs) go through [`esc`] instead, so what was checked is what is written.
pub(crate) fn esc_text(text: &str) -> Cow<'_, str> {
    match decode(text) {
        Cow::Borrowed(text) => esc(text),
        Cow::Owned(text) => Cow::Owned(esc(&text).into_owned()),
    }
}

/// Appends an unsigned integer in decimal.
fn push_u64(out: &mut String, mut value: u64) {
    let mut digits = [0_u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        if let Some(digit) = digits.get_mut(at) {
            *digit = b'0' + u8::try_from(value % 10).unwrap_or(0);
        }
        value /= 10;
        if value == 0 || at == 0 {
            break;
        }
    }
    for &digit in digits.get(at..).unwrap_or(&[]) {
        out.push(char::from(digit));
    }
}

/// Appends a coordinate rounded to two decimals, without trailing zeros or negative zero.
pub(crate) fn push_num(out: &mut String, value: f64) {
    let n = js_round(value * 100.0);
    if n == 0.0 {
        out.push('0');
        return;
    }
    if n.is_nan() {
        out.push_str("NaN");
        return;
    }
    if n.is_infinite() {
        out.push_str(if n > 0.0 { "Infinity" } else { "-Infinity" });
        return;
    }

    let n = if n < 0.0 {
        out.push('-');
        -n
    } else {
        n
    };

    // ponytail: Pele prints hundredths of 1e11 and more with `String(n / 100)`, which turns to
    // exponents past 1e21. This keeps the two-decimal form, saturating at `u64::MAX`.
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "n is a positive whole number")]
    let n = n as u64;
    push_u64(out, n / 100);

    let fraction = n % 100;
    if fraction == 0 {
        return;
    }
    out.push('.');
    out.push(char::from(b'0' + u8::try_from(fraction / 10).unwrap_or(0)));
    if !fraction.is_multiple_of(10) {
        out.push(char::from(b'0' + u8::try_from(fraction % 10).unwrap_or(0)));
    }
}

/// A coordinate rounded to two decimals, without trailing zeros or negative zero.
pub(crate) fn num(value: f64) -> String {
    let mut out = String::new();
    push_num(&mut out, value);
    out
}

/// Writes a measured label as SVG text centered on (`cx`, `cy`). `attrs` go on the text element;
/// `icons` draws the label's icons.
pub(crate) fn label_svg(label: &Label, cx: f64, cy: f64, attrs: &str, icons: Option<IconResolver<'_>>) -> String {
    let lines = &label.lines;
    if lines.is_empty() {
        return String::new();
    }

    let lh = label.line_height;
    let shift = label.size * 0.35;
    let mut y = cy - label.height / 2.0 + lh / 2.0 + shift;
    let mut out = String::new();

    if let [line] = lines.as_slice()
        && let [span] = line.as_slice()
        && span.icon.is_none()
        && span.style == 0
    {
        out.push_str("<text");
        out.push_str(attrs);
        out.push_str(" x=\"");
        push_num(&mut out, cx);
        out.push_str("\" y=\"");
        push_num(&mut out, y);
        out.push_str("\" text-anchor=\"middle\">");
        out.push_str(&esc(&span.text));
        out.push_str("</text>");
        return out;
    }

    let shared = shared_style(label);
    let mut body = String::new();
    let mut extra = String::new();
    for (i, line) in lines.iter().enumerate() {
        if line.iter().any(|span| span.icon.is_some()) {
            let mut x = cx - label.widths.get(i).copied().unwrap_or(f64::NAN) / 2.0;
            for span in line {
                if let Some(icon) = &span.icon {
                    let side = label.size * 1.1;
                    extra.push_str("<svg class=\"ondine-icon\" data-icon=\"");
                    extra.push_str(&esc_text(icon));
                    extra.push_str("\" x=\"");
                    push_num(&mut extra, x);
                    extra.push_str("\" y=\"");
                    push_num(&mut extra, y - shift - side / 2.0);
                    extra.push_str("\" width=\"");
                    push_num(&mut extra, side);
                    extra.push_str("\" height=\"");
                    push_num(&mut extra, side);
                    extra.push_str(
                        "\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\">",
                    );
                    if let Some(resolve) = icons
                        && let Some(inner) = resolve(icon)
                    {
                        extra.push_str(&inner);
                    }
                    extra.push_str("</svg>");
                } else if !span.text.is_empty() {
                    body.push_str("<tspan x=\"");
                    push_num(&mut body, x);
                    body.push_str("\" y=\"");
                    push_num(&mut body, y);
                    body.push_str("\" text-anchor=\"start\"");
                    body.push_str(&span_style(span.style & !shared));
                    body.push('>');
                    body.push_str(&esc(&span.text));
                    body.push_str("</tspan>");
                }
                x += span.width;
            }
        } else {
            for (j, span) in line.iter().enumerate() {
                body.push_str("<tspan");
                if j == 0 {
                    body.push_str(" x=\"");
                    push_num(&mut body, cx);
                    body.push_str("\" y=\"");
                    push_num(&mut body, y);
                    body.push('"');
                }
                body.push_str(&span_style(span.style & !shared));
                body.push('>');
                body.push_str(&esc(&span.text));
                body.push_str("</tspan>");
            }
            if line.is_empty() {
                body.push_str("<tspan x=\"");
                push_num(&mut body, cx);
                body.push_str("\" y=\"");
                push_num(&mut body, y);
                body.push_str("\"> </tspan>");
            }
        }
        y += lh;
    }

    out.push_str("<text");
    out.push_str(&text_style(attrs, shared));
    out.push_str(" text-anchor=\"middle\" xml:space=\"preserve\">");
    out.push_str(&body);
    out.push_str("</text>");
    out.push_str(&extra);
    out
}

/// The attribute that makes text bold, at the weight the root sets.
const BOLD_ATTR: &str = " font-weight=\"var(--_w)\"";
/// The attribute that makes text italic.
const ITALIC_ATTR: &str = " font-style=\"italic\"";

/// The attribute that underlines text.
const UNDERLINE_ATTR: &str = " text-decoration=\"underline\"";
/// The attributes that make text a subscript.
const SUB_ATTR: &str = " baseline-shift=\"sub\" font-size=\"smaller\"";
/// The attributes that make text a superscript.
const SUP_ATTR: &str = " baseline-shift=\"super\" font-size=\"smaller\"";

/// The attributes for a span's style bits. Monospace needs none: every label is monospace.
pub(crate) fn span_style(style: u8) -> String {
    let mut out = String::new();
    if style & BOLD != 0 {
        out.push_str(BOLD_ATTR);
    }
    if style & ITALIC != 0 {
        out.push_str(ITALIC_ATTR);
    }
    if style & UNDERLINE != 0 {
        out.push_str(UNDERLINE_ATTR);
    }
    if style & SUB != 0 {
        out.push_str(SUB_ATTR);
    } else if style & SUP != 0 {
        out.push_str(SUP_ATTR);
    }
    out
}

/// The emphasis every span of a label has. It is written once, on the text element, where a CSS
/// rule for the label reaches it.
pub(crate) fn shared_style(label: &Label) -> u8 {
    let mut shared = BOLD | ITALIC;
    let mut any = false;
    for span in label.lines.iter().flatten() {
        if span.icon.is_some() || span.text.is_empty() {
            continue;
        }
        shared &= span.style;
        any = true;
    }
    if any { shared } else { 0 }
}

/// Adds that emphasis to a text element's attributes, unless they give a weight or style of
/// their own.
pub(crate) fn text_style(attrs: &str, shared: u8) -> Cow<'_, str> {
    let bold = shared & BOLD != 0 && !attrs.contains(" font-weight=\"");
    let italic = shared & ITALIC != 0 && !attrs.contains(" font-style=\"");
    if !bold && !italic {
        return Cow::Borrowed(attrs);
    }

    let mut out = String::with_capacity(attrs.len() + 48);
    out.push_str(attrs);
    if bold {
        out.push_str(BOLD_ATTR);
    }
    if italic {
        out.push_str(ITALIC_ATTR);
    }
    Cow::Owned(out)
}
