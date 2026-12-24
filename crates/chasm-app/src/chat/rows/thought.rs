use super::*;

impl ChatView {
    /// Thoughts in a row as one, folded unless opened. Open, they read as
    /// Markdown in a well of their own, which follows the thought while
    /// it streams and a long one scrolls in.
    pub(in crate::chat::rows) fn thoughts(
        &mut self,
        key: &RowKey,
        thoughts: &[&TimelineRow],
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.model.is_open(key);
        let streaming = (thoughts.last()).is_some_and(|t| t.item.status == ItemStatus::Streaming);
        let shown: Vec<(&chasm_model::ItemId, &str)> = (thoughts.iter())
            .filter_map(|t| match &t.item.body {
                ItemBody::Reasoning { text } => Some((&t.item.id, text.trim())),
                _ => None,
            })
            .filter(|(_, t)| !t.is_empty())
            .collect();
        // The first thought's item keys the Markdown the thoughts join in.
        let id = shown.first().map(|(id, _)| (*id).clone());
        let text = shown
            .iter()
            .map(|(_, t)| *t)
            .collect::<Vec<_>>()
            .join("\n\n");
        // A thought still being had shows a shimmering label by its
        // icon in place of the chevron; a click folds it once it has
        // text to show.
        let header = if streaming {
            fold_row(icon(Icon::Brain, style::icon::I12).text_color(style::faint()))
                .child(ui::shimmer("Thinking…"))
        } else {
            fold_row(ui::chevron(open, style::icon::I12)).child(div().child("Thought"))
        };
        let mut col = div().flex().flex_col();
        col = match id {
            Some(_) => col.child(foldable(header, cx.listener(toggle(key)))),
            None => col.child(header),
        };
        if let (true, Some(id)) = (open, id) {
            // Where the well is already scrolled to the end it stays
            // there as the thought grows; scrolled up, it stays put.
            if streaming
                && let Some(handle) = self.wells.get(&(key.clone(), Well::Thought))
                && handle.offset().y <= -handle.max_offset().y + px(2.)
            {
                handle.scroll_to_bottom();
            }
            let styles = (
                self.markup_thought.clone(),
                self.markup_thought_plain.clone(),
            );
            let body = self.markdown_body(&id, streaming, &text, ix, styles);
            let well = div().pl(style::r(22.)).pt(style::r(2.)).child(body);
            col = col.child(self.capped(key, Well::Thought, well, streaming, cx));
        }
        col.into_any_element()
    }

    /// A call managing the agent's subagents, as one quiet line: what it
    /// does to which of them, and for how long. Its input copies as JSON.
    pub(in crate::chat::rows) fn agents_line(
        &mut self,
        key: &RowKey,
        row: &TimelineRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = &row.item;
        let ItemBody::ToolCall {
            name,
            input,
            result,
            ended_ms,
            ..
        } = &item.body
        else {
            return div().into_any_element();
        };
        let state = self.call_state(item.status, result.as_ref());
        let running = state == ToolState::Running;
        let outcome = match state {
            ToolState::Failed => Some(
                icon(Icon::X, style::icon::I11)
                    .text_color(style::fail())
                    .into_any_element(),
            ),
            ToolState::Interrupted => Some(
                icon(Icon::Square, style::icon::I12)
                    .text_color(style::wait())
                    .into_any_element(),
            ),
            ToolState::Running | ToolState::Done => Some(
                icon(Icon::Agent, style::icon::I12)
                    .text_color(style::faint())
                    .into_any_element(),
            ),
        };
        let slot = self.glyph_slot(&item.id, running, outcome, cx);
        let time = match ended_ms {
            _ if running => ticking(
                ElementId::Name(format!("agents-time-{}", item.id).into()),
                item.at_ms,
                |ms| {
                    if ms < 2000 {
                        String::new()
                    } else {
                        whole_secs(ms)
                    }
                },
            ),
            Some(end) => div().child(whole_secs(*end - item.at_ms)),
            None => div(),
        };
        let group = group_name("agents-call", key);
        let (id, json) = (item.id.clone(), input_json(input));
        let copy = self.copy_button(
            "copy-input",
            &group,
            CopyOf::Input(item.id.clone()),
            move |this, cx| this.copied(CopyOf::Input(id.clone()), json.clone(), cx),
            cx,
        );
        fold_row(slot)
            .group(group.clone())
            .child(Hover::probe(group.clone()))
            .child(ellipsis(agents_call(name, input, running)).min_w_0())
            .child(
                time.flex_none()
                    .text_color(style::faint())
                    .beside(style::ty::CAPTION, style::ty::LABEL),
            )
            .child(div().flex_1())
            .child(Hover::revealed(copy, &group))
            .into_any_element()
    }

    /// The checklist of an agent's tasks.
    pub(in crate::chat::rows) fn render_todo_list(todos: &[chasm_model::Todo]) -> AnyElement {
        let done = todos
            .iter()
            .filter(|t| t.status == TodoStatus::Completed)
            .count();
        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .ty(style::ty::LABEL)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S9)
                    .min_h(style::height::H24)
                    .pl(style::space::S2)
                    .text_color(style::muted())
                    .child("Tasks")
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if done == todos.len() {
                                style::run()
                            } else {
                                style::faint()
                            })
                            .child(format!("{done}/{}", todos.len()))
                            .beside(style::ty::CAPTION, style::ty::LABEL),
                    ),
            )
            .children(todos.iter().map(|t| {
                let (glyph, color, glyph_color) = match t.status {
                    TodoStatus::Completed => (Icon::Check, style::text2(), style::muted()),
                    TodoStatus::InProgress => (Icon::Dot, style::strong(), style::run()),
                    TodoStatus::Pending => (Icon::Circle, style::text2(), style::faint()),
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(style::height::H22)
                    .pl(style::space::S2)
                    .text_color(color)
                    .child(icon(glyph, style::icon::I12).text_color(glyph_color))
                    .child(ellipsis(t.content.clone()))
            }))
            .into_any_element()
    }

    /// A plan, with how it was answered when the agent asked to carry it
    /// out: `answer` is its request's resolution, `None` while open.
    pub(in crate::chat::rows) fn render_plan(
        &mut self,
        item: &Item,
        markdown: &str,
        answer: Option<Option<&Resolution>>,
        ix: usize,
    ) -> AnyElement {
        let status = answer.map(plan_status);
        let feedback = match answer {
            Some(Some(Resolution::Denied {
                message: Some(message),
                ..
            })) if message.trim() != chasm_model::DENIED_WITHOUT_MESSAGE => Some(message.clone()),
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p(style::r(12.))
            .border_1()
            .border_color(style::border())
            .rounded(style::radius::R8)
            .bg(style::panel())
            .debug_selector(|| "plan-card".into())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .ty(style::ty::CAPTION)
                    .child(div().text_color(style::faint()).child("Plan"))
                    .child(div().flex_1())
                    .children(status.map(|(glyph, tone, label)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(tone)
                            .debug_selector(|| "plan-status".into())
                            .child(glyph)
                            .child(label)
                    })),
            )
            .child(self.markdown(item, markdown, ix))
            .children(feedback.map(|feedback| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt(style::space::S8)
                    .border_t_1()
                    .border_color(style::border())
                    .child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child("Feedback"),
                    )
                    .child(div().text_color(style::soft()).child(feedback))
            }))
            .into_any_element()
    }
}

/// The names of the subagents a call managing them is for.
pub(in crate::chat::rows) fn agent_names(input: &serde_json::Value) -> Vec<String> {
    (input["names"].as_array().into_iter().flatten())
        .filter_map(|n| n.as_str())
        .map(str::to_owned)
        .collect()
}

/// What call `name` managing subagents does, by the names it gives them:
/// "Waiting for explore", "Closed docs", "Waited for 3 subagents".
pub(in crate::chat::rows) fn agents_call(
    name: &str,
    input: &serde_json::Value,
    running: bool,
) -> String {
    let names = agent_names(input);
    let who = match names.as_slice() {
        [] => "subagents".to_owned(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        many => format!("{} subagents", many.len()),
    };
    let (doing, done) = match name {
        "wait" => ("Waiting for", "Waited for"),
        "send" => ("Sending input to", "Sent input to"),
        "close" => ("Closing", "Closed"),
        "resume" => ("Resuming", "Resumed"),
        "interrupt" => ("Interrupting", "Interrupted"),
        _ => ("Managing", "Managed"),
    };
    format!("{} {who}", if running { doing } else { done })
}

/// A thought as one line. A summary in sections that each open with a
/// bold title, as OpenAI models write them, shows its latest finished
/// title without its markers; other text shows its words.
pub(in crate::chat::rows) fn thought_line(text: &str) -> String {
    if !text.trim_start().starts_with("**") {
        return text.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    fn title(line: &str) -> Option<&str> {
        let inner = line.trim().strip_prefix("**")?.strip_suffix("**")?.trim();
        (!inner.is_empty() && !inner.contains("**")).then_some(inner)
    }
    // A title still streaming has no closing markers yet, so the one
    // before it shows until it closes.
    text.lines()
        .rev()
        .find_map(title)
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_titled_summary_shows_its_latest_title_as_its_line() {
        // OpenAI summaries: sections of a bold title, often alone.
        let titles = "**Reviewing alias mapping tests**\n\n**Running app clippy check**\n\n";
        assert_eq!(thought_line(titles), "Running app clippy check");
        let bodied =
            "**Checking tests**\n\nThe tests cover\nboth cases.\n\n**Running  checks**\n\nNext.";
        assert_eq!(thought_line(bodied), "Running checks");
        // A title still streaming leaves the one before it.
        assert_eq!(
            thought_line(&format!("{titles}**Running app pa")),
            "Running app clippy check"
        );
        assert_eq!(thought_line("**Runn"), "");
        // Other thinking reads as its words.
        assert_eq!(
            thought_line("I should **check**\n\nthe tests"),
            "I should **check** the tests"
        );
    }
}
