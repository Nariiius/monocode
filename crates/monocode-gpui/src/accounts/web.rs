//! Website accounts retain normal provider metadata, with browser-owned login.
use super::*;

impl Accounts {
    pub(super) fn start_web_auth(
        &mut self,
        kind: Kind,
        id: &str,
        action: AuthAction,
        adding: Option<Account>,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        if let Err(error) = accounts::validate_id(id) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        let id = id.to_owned();
        self.error = None;
        if action == AuthAction::SignOut {
            self.working = true;
            cx.emit(AccountEvent::Removing(kind, id.clone()));
            let (tx, rx) = async_channel::bounded(1);
            let clear_id = id.clone();
            cx.defer(move |cx| {
                crate::web_chat::forget_account(kind, &clear_id, cx, move |result| {
                    let _ = tx.try_send(result);
                });
            });
            cx.spawn(async move |this, cx| {
                let result = rx
                    .recv()
                    .await
                    .unwrap_or_else(|_| Err("Browser sign-out was cancelled".into()));
                let _ = this.update(cx, |this, cx| {
                    this.working = false;
                    match result {
                        Ok(()) => {
                            this.invalidate(kind, &id, cx);
                            cx.emit(AccountEvent::Updated);
                        }
                        Err(error) => this.error = Some(error),
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
            return;
        }
        // Save the account before opening its login. Adding a browser profile
        // does not claim that the user has completed website authentication.
        let mut book = self.book.clone();
        if let Some(account) = adding {
            book.accounts.push(account);
        }
        if !book.exists(kind, &id) {
            self.error = Some("This browser account no longer exists".into());
            cx.notify();
            return;
        }
        self.working = true;
        let store = self.store.clone();
        let saved = book.clone();
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.save_provider_accounts(&saved) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.working = false;
                match result {
                    Ok(()) => {
                        this.book = book;
                        this.editor = None;
                        cx.emit(AccountEvent::Updated);
                        let entity = cx.entity().downgrade();
                        cx.defer(move |cx| {
                            if let Err(error) = crate::web_chat::open_account(kind, &id, cx) {
                                let _ = entity.update(cx, |this, cx| {
                                    this.error = Some(error);
                                    cx.notify();
                                });
                            }
                        });
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
