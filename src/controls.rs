//! Embedded 20-unit line drawings. No font, runtime asset directory or network lookup.
use gpui::{prelude::FluentBuilder, *};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Back,
    Next,
    Shuffle,
    Avoid,
    Undo,
    Save,
    Saved,
    Waiting,
    External,
    Settings,
    Expand,
    Collapse,
    Minimize,
    Maximize,
    Restore,
    Close,
}

impl Icon {
    fn art(self) -> &'static str {
        macro_rules! line { ($d:literal) => { concat!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20"><path fill="none" stroke="white" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" d=""#, $d, r#""/></svg>"#) }; }
        match self {
            Self::Back => line!("M12 4.5 6.5 10l5.5 5.5"),
            Self::Next => line!("M8 4.5l5.5 5.5L8 15.5"),
            Self::Avoid => {
                line!("M17.5 10a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0M4.7 4.7l10.6 10.6")
            }
            Self::Undo => line!("M7 3 2.8 7.3 7 11.5M3 7.3h9a5 5 0 0 1 0 10H9"),
            Self::Shuffle => line!(
                "M2.5 5.5h2c4.5 0 6.3 9 10.7 9H17m-2.4-2.6 2.7 2.6-2.7 2.5M2.5 14.5h2c1.9 0 3.2-1.6 4.2-3.1m2.6-3.5c1-1.4 2.1-2.4 3.9-2.4H17m-2.4-2.6 2.7 2.6L14.6 8"
            ),
            Self::Save => line!("M5 16.8V4.4Q5 3 6.4 3h7.2Q15 3 15 4.4v12.4l-5-3.4z"),
            Self::Saved => line!("M3.6 10.2l4.1 4.1 8.7-9"),
            Self::Waiting => line!("M10 3a7 7 0 1 0 6.9 8M10 6v4l2.6 1.6"),
            Self::External => line!(
                "M9 4H5a1.6 1.6 0 0 0-1.6 1.6V15A1.6 1.6 0 0 0 5 16.6h9.4A1.6 1.6 0 0 0 16 15v-4M10 10l6.5-6.5M12 3.5h4.5V8"
            ),
            Self::Settings => line!(
                "M3 6h4m5 0h5M3 14h8m5 0h1M11.5 6a2.3 2.3 0 1 1-4.6 0 2.3 2.3 0 1 1 4.6 0m4.3 8a2.3 2.3 0 1 1-4.6 0 2.3 2.3 0 1 1 4.6 0"
            ),
            Self::Expand => line!("M3 8V3h5m4 0h5v5m0 4v5h-5m-4 0H3v-5"),
            Self::Collapse => line!("M3 7.5h4.5V3m5 0v4.5H17m0 5h-4.5V17m-5 0v-4.5H3"),
            Self::Minimize => line!("M4 10.5h12"),
            Self::Maximize => line!("M4 4h12v12H4z"),
            Self::Restore => line!("M7 4V2.8h10.2V13H16M3 7h10v10H3z"),
            Self::Close => line!("M4.5 4.5l11 11m0-11-11 11"),
        }
    }
}

struct Hint(&'static str);
impl Render for Hint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(9.))
            .py(px(5.))
            .bg(rgb(0x202124))
            .border_1()
            .border_color(rgb(0x515156))
            .rounded_md()
            .font_family("Yu Gothic UI")
            .text_color(rgb(0xf7f3ed))
            .text_size(px(12.))
            .child(self.0)
    }
}

pub fn rail() -> Div {
    div()
        .flex()
        .items_center()
        .p(px(3.))
        .gap(px(2.))
        .rounded(px(12.))
        .bg(rgba(0x141519ed))
        .border_1()
        .border_color(rgba(0xffffff33))
        .occlude()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Primary,
    Confirmed,
    Chrome,
    Off,
}

pub fn icon_button(id: &'static str, icon: Icon, label: &'static str, tone: Tone) -> Stateful<Div> {
    let compact = tone == Tone::Chrome;
    let enabled = !matches!(tone, Tone::Off | Tone::Confirmed);
    let (fg, bg) = match tone {
        Tone::Primary => (0x19191b, 0xf0dfc7ff),
        Tone::Off => (0x96979e, 0xffffff08),
        Tone::Confirmed => (0xb2e7c8, 0x233c32ff),
        _ => (0xf3f1ed, 0x00000000),
    };
    div()
        .id(id)
        .role(Role::Button)
        .accessibility_id(id)
        .aria_label(label)
        .w(px(if compact { 44. } else { 48. }))
        .h(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(rgba(bg))
        .tooltip(move |_, cx| cx.new(|_| Hint(label)).into())
        .when(enabled, |d| {
            d.cursor_pointer().hover(move |s| {
                s.bg(rgb(if icon == Icon::Close {
                    0x98404a
                } else if tone == Tone::Primary {
                    0xffecd3
                } else {
                    0x42444a
                }))
            })
        })
        .child(
            svg()
                .data(icon.art().as_bytes())
                .size(px(if compact { 16. } else { 20. }))
                .text_color(rgb(fg)),
        )
}
pub fn eagle_button(icon: Icon, label: &'static str, tone: Tone) -> Stateful<Div> {
    let hint = if icon == Icon::Save && tone == Tone::Primary {
        "Save to Eagle (S)"
    } else {
        label
    };
    icon_button("primary", icon, hint, tone)
        .w(px(148.))
        .gap(px(7.))
        .text_size(px(13.))
        .text_color(rgb(match tone {
            Tone::Confirmed => 0xb2e7c8,
            Tone::Primary => 0x19191b,
            _ => 0xb5b1aa,
        }))
        .child(label)
}
