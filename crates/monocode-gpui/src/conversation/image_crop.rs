use super::*;
use crate::document_surface::{DocumentSurface, Message};
use base64::Engine;
use monocode_core::documents;
use serde_json::json;
use std::path::PathBuf;

pub(super) struct Crop {
    path: PathBuf,
    bytes: Vec<u8>,
    surface: Entity<DocumentSurface>,
    _events: Subscription,
    busy: bool,
}
impl Conversation {
    pub(crate) fn native_surfaces_visible(&self, visible: bool, cx: &gpui::App) {
        if !visible && let Some(crop) = &self.image_crop {
            crop.surface.read(cx).hide();
        }
    }
    pub(super) fn crop_attachment(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.attachments.contains(&path) {
            return;
        }
        let source = path.clone();
        let work = cx.background_executor().spawn(async move {
            let bytes = documents::read(&source)?;
            let mime = monocode_core::composer::image_mime(&source).ok_or("Unsupported image")?;
            let data = format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            );
            Ok::<_, String>((bytes, data))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if !this.attachments.contains(&path) {
                    return;
                }
                match result {
                    Ok((bytes, data)) => {
                        let surface = cx.new(|_| {
                            DocumentSurface::new(crate::file_editor::studio::markup(
                                &json!({"kind":"crop","image":data}),
                            ))
                        });
                        let events =
                            cx.subscribe(&surface, |this, surface, event: &Message, cx| {
                                if this.image_crop.as_ref().is_none_or(|crop| {
                                    crop.surface.entity_id() != surface.entity_id()
                                }) {
                                    return;
                                }
                                if event.0["type"] == "cancel-crop" {
                                    this.image_crop = None;
                                    cx.notify();
                                } else if event.0["type"] == "crop" {
                                    this.finish_image_crop(&event.0, cx);
                                }
                            });
                        this.image_crop = Some(Crop {
                            path,
                            bytes,
                            surface,
                            _events: events,
                            busy: false,
                        });
                    }
                    Err(e) => this.attachment_error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn finish_image_crop(&mut self, value: &serde_json::Value, cx: &mut Context<Self>) {
        let Some(crop) = &mut self.image_crop else {
            return;
        };
        if crop.busy {
            return;
        }
        let mut rectangle = [0; 4];
        for (i, name) in ["x", "y", "width", "height"].iter().enumerate() {
            let Some(n) = value[*name].as_u64().and_then(|v| u32::try_from(v).ok()) else {
                return;
            };
            rectangle[i] = n;
        }
        crop.busy = true;
        let source = crop.surface.entity_id();
        let attachment_snapshot = self.attachments.clone();
        let mut candidate = attachment_snapshot.clone();
        let path = crop.path.clone();
        let expected = crop.bytes.clone();
        let store = self.store.clone();
        let id = self.summary.id;
        let work = cx.background_executor().spawn(async move {
            let dir = locked(&store)?
                .thread_attachments_dir(id)?
                .ok_or("Save this chat before cropping an attachment")?;
            let new = documents::crop_image(&path, &expected, rectangle, &dir)?;
            if let Some(at) = candidate.iter().position(|p| p == &path) {
                candidate[at] = new.clone();
            }
            monocode_core::composer::validate_attachments(&candidate)?;
            Ok::<_, String>((path, new))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .image_crop
                    .as_ref()
                    .is_none_or(|crop| crop.surface.entity_id() != source)
                {
                    return;
                }
                let result=if this.attachments!=attachment_snapshot{Err("Attachments changed while cropping. Apply the crop again to the current draft.".into())}else{result};
                match result {
                    Ok((old, new)) => {
                        if let Some(at) = this.attachments.iter().position(|p| p == &old) {
                            this.attachments[at] = new;
                        }
                        this.image_crop = None;
                    }
                    Err(error) => {
                        if let Some(crop) = &mut this.image_crop {
                            crop.busy = false;
                            crop.surface
                                .read(cx)
                                .send(&json!({"type":"message","message":error,"error":true}));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn image_crop_panel(&self, _: &mut Context<Self>) -> Option<AnyElement> {
        let crop = self.image_crop.as_ref()?;
        Some(
            div()
                .absolute()
                .occlude()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(black(0.4))
                .child(
                    div()
                        .w_full()
                        .max_w(px(720.))
                        .h(px(540.))
                        .max_h_full()
                        .rounded_lg()
                        .overflow_hidden()
                        .border_1()
                        .border_color(content(0.12))
                        .bg(background_base())
                        .child(crop.surface.clone()),
                )
                .into_any_element(),
        )
    }
}
