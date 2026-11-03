use super::*;
use gpui::{App, KeyBinding, actions};

actions!(
    chat_navigation,
    [
        PreviousMessage,
        NextMessage,
        FirstMessage,
        LastMessage,
        CopyMessage,
        RecallMessage,
        EditMessage,
        ForkMessage,
        ExitBrowse
    ]
);

pub(crate) fn bind(cx: &mut App) {
    let session = Some(
        "(Session || TranscriptBrowse) && !Completion && !PopoverMenu && !Prompt && !CodeEditor",
    );
    cx.bind_keys([
        KeyBinding::new("alt-up", PreviousMessage, session),
        KeyBinding::new("alt-down", NextMessage, session),
        KeyBinding::new("up", PreviousMessage, Some("TranscriptBrowse")),
        KeyBinding::new("k", PreviousMessage, Some("TranscriptBrowse")),
        KeyBinding::new("down", NextMessage, Some("TranscriptBrowse")),
        KeyBinding::new("j", NextMessage, Some("TranscriptBrowse")),
        KeyBinding::new("home", FirstMessage, Some("TranscriptBrowse")),
        KeyBinding::new("end", LastMessage, Some("TranscriptBrowse")),
        KeyBinding::new("c", CopyMessage, Some("TranscriptBrowse")),
        KeyBinding::new("enter", RecallMessage, Some("TranscriptBrowse")),
        KeyBinding::new("e", EditMessage, Some("TranscriptBrowse")),
        KeyBinding::new("f", ForkMessage, Some("TranscriptBrowse")),
        KeyBinding::new("escape", ExitBrowse, Some("TranscriptBrowse")),
    ]);
}

impl Conversation {
    pub(super) fn fork_browse(&mut self, cx: &mut Context<Self>) {
        let view = self.transcript.read(cx);
        let Some((row, role, _)) = view.browse_selected() else {
            return;
        };
        if role != "user" {
            self.status = "Select a user prompt to fork from".into();
            cx.notify();
            return;
        }
        if view.older_history_cursor().is_some() {
            self.status = "Load all older history before forking from a prompt".into();
            cx.notify();
            return;
        }
        let index = view.source_rows()[..row]
            .iter()
            .filter(|r| r.first && r.role == "user")
            .count();
        self.duplicate_session(
            monocode_core::store::ForkBoundary::BeforeUser { user_index: index },
            cx,
        );
    }
    pub(super) fn browse(
        &mut self,
        delta: isize,
        edge: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.fork_pending
            || self.loading
            || self.input.read(cx).is_composing()
            || self.btw.is_some()
            || self.menu.is_some()
            || self.needs_history_restore()
        {
            return;
        }
        self.transcript.update(cx, |view, cx| {
            view.browse_step(delta, edge, window, cx);
        });
        cx.notify();
    }
    pub(super) fn exit_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.transcript
            .update(cx, |view, cx| view.browse_exit(true, cx));
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }
    pub(super) fn recall_browse(
        &mut self,
        edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, role, text)) = self.transcript.read(cx).browse_selected() else {
            return;
        };
        if role != "user" {
            self.status = "Select a user message to recall or rewind".into();
            cx.notify();
            return;
        }
        if !self.input.read(cx).content.is_empty() || !self.attachments.is_empty() {
            self.status = "Your draft is preserved; clear it before recalling a message".into();
            cx.notify();
            return;
        }
        let row = if edit {
            if self.busy
                || self.stopping
                || !monocode_core::provider::supports_rewind(Kind::from_id(&self.summary.provider))
            {
                self.status =
                    "Rewind requires an idle conversation and a provider with rewind support"
                        .into();
                cx.notify();
                return;
            }
            let Some(row) = self.transcript.read(cx).browse_store_row() else {
                self.status =
                    "This message is in an older read-only history page; recall its text instead"
                        .into();
                cx.notify();
                return;
            };
            row
        } else {
            0
        };
        self.transcript
            .update(cx, |view, cx| view.browse_exit(false, cx));
        if edit {
            self.begin_edit_last_turn(row, window, cx);
        } else {
            self.input.update(cx, |input, cx| input.set_text(text, cx));
            self.status = "Recalled message — history unchanged".into();
            window.focus(&self.input.focus_handle(cx), cx);
        }
        cx.notify();
    }
    pub(super) fn copy_browse(&self, cx: &mut Context<Self>) {
        if let Some((_, _, text)) = self.transcript.read(cx).browse_selected() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }
    pub(super) fn navigation_hint(&self, cx: &Context<Self>) -> Option<AnyElement> {
        self.transcript.read(cx).browsing().then(|| div().id("chat-browse-hint").role(Role::Status).aria_label("Browsing chat. Up/down or J/K to move; C to copy; Enter to recall; E to edit with provider rewind; F to fork; Escape to return to draft.").px_4().py_1().flex().items_center().gap_2().text_size(px(11.)).text_color(content(0.5)).child(icon("keyboard",12.)).child("↑↓ / J K · C copy · Enter recall · E rewind · F fork · Esc return").into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::{store::Store, transcript::Transcript};
    use std::sync::Mutex;

    #[gpui::test]
    fn keyboard_browsing_preserves_draft_and_ime_then_returns_focus(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            bind(cx);
            crate::input::bind(cx);
            cx.set_reduce_motion(true);
        });
        let store = Store::open(Path::new(":memory:")).unwrap();
        let mut summary = store.create("omp", "/project").unwrap();
        summary.has_messages = true;
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(gpui::WindowOptions::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |chat, window, cx| {
                chat.loaded = true;
                let mut history = Transcript::default();
                history.begin("user");
                history.append("original prompt");
                history.begin("assistant");
                history.append("reply");
                chat.transcript
                    .update(cx, |view, cx| view.patch(0, history.rows, cx));
                chat.input
                    .update(cx, |input, cx| input.set_text("unsent draft".into(), cx));
                window.focus(&chat.input.focus_handle(cx), cx);
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        visual.run_until_parked();
        visual.simulate_keystrokes("alt-up");
        window
            .update(visual, |chat, window, cx| {
                assert!(chat.transcript.read(cx).browsing());
                assert_eq!(chat.input.read(cx).content.as_str(), "unsent draft");
                chat.recall_browse(false, window, cx);
                assert!(chat.transcript.read(cx).browsing());
                chat.exit_browse(window, cx);
                assert!(chat.input.focus_handle(cx).is_focused(window));
                assert_eq!(chat.input.read(cx).content.as_str(), "unsent draft");
            })
            .unwrap();
    }
}
