use super::*;
use gpui::{
    Bounds, ScrollDelta, ScrollWheelEvent, TestAppContext, TouchPhase, VisualTestContext,
    WindowBounds, WindowHandle, WindowOptions, point, size,
};

fn window(section: Section, cx: &mut TestAppContext) -> WindowHandle<SettingsView> {
    let window = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1200.), px(800.)),
                ))),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|cx| {
                    let mut view = SettingsView::new(
                        section,
                        Preferences::default(),
                        SettingsContext::default(),
                        cx,
                    );
                    view.discovery_task = None;
                    view.discovery_loading = false;
                    view
                })
            },
        )
        .unwrap()
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    window
}

#[gpui::test]
fn workspace_style_is_only_offered_under_the_new_layout(cx: &mut TestAppContext) {
    let window = window(Section::Appearance, cx);
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    for classic in [false, true, false] {
        window
            .update(visual, |view, _, cx| {
                view.ctx.classic = classic;
                view.ctx.new_layout_boxy = true;
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(
            visual
                .debug_bounds("settings-new-layout-style-boxy")
                .is_some(),
            !classic
        );
        assert_eq!(
            visual
                .debug_bounds("settings-new-layout-style-rounded")
                .is_some(),
            !classic
        );
        assert!(
            visual
                .debug_bounds("settings-collapsed-project-rail-hidden")
                .is_none()
        );
    }
}

#[gpui::test]
fn skills_document_has_its_own_full_height_pane_and_compact_actions(cx: &mut TestAppContext) {
    let window = window(Section::Skills, cx);
    window
        .update(cx, |view, _, cx| {
            let path = std::path::PathBuf::from("/project/.agents/skills/review/SKILL.md");
            view.discovery.skills = vec![data::Skill {
                name: "review".into(),
                description: "Review changes".into(),
                path: path.clone(),
                scope: "project".into(),
                provider: "agents".into(),
                availability: Ok(Default::default()),
            }];
            view.skill_preview = Some(path);
            view.skill_preview_text = Some(Ok(skill_document::DocumentData::new(format!(
                "---\nname: review\n---\n# Review\n\n{}",
                "Instructions.\n\n".repeat(150)
            ))));
            cx.notify();
        })
        .unwrap();
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    let left = visual.debug_bounds("skills-list-scroll").unwrap();
    let right = visual.debug_bounds("skill-preview-pane").unwrap();
    let body = visual.debug_bounds("skill-document").unwrap();
    assert_eq!(left.size.height, px(800.));
    assert_eq!(right.size.height, px(800.));
    assert!(right.left() >= left.right());
    assert!(body.bottom() <= right.bottom());
    assert!(body.size.height > px(600.));
    assert!(visual.debug_bounds("transcript").is_none());
    for id in [
        "skill-preview-action",
        "skill-copy-action",
        "skill-reveal-action",
    ] {
        assert_eq!(
            visual.debug_bounds(id).unwrap().size,
            size(px(20.), px(20.))
        );
    }
    let source = visual
        .debug_bounds("settings-skill-document-source")
        .unwrap();
    assert!(source.size.width < px(100.));
    visual.simulate_click(source.center(), Default::default());
    visual.run_until_parked();
    window
        .update(visual, |view, _, _| {
            assert_eq!(view.prefs.skill_source_paths.len(), 1)
        })
        .unwrap();
    visual.simulate_resize(size(px(700.), px(800.)));
    visual.run_until_parked();
    // Deliver the frame that applies the measured Skills container breakpoint.
    visual.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    visual.run_until_parked();
    let left = visual.debug_bounds("skills-list-scroll").unwrap();
    let right = visual.debug_bounds("skill-preview-pane").unwrap();
    assert!(
        right.top() >= left.bottom(),
        "list={left:?}, preview={right:?}"
    );
    assert_eq!(left.size.width, px(700.));
    assert_eq!(right.size.width, px(700.));
    assert!(visual.debug_bounds("skill-document").unwrap().size.height > px(200.));
}

#[gpui::test]
fn skills_settings_scroll_to_last_row_with_preview_open(cx: &mut TestAppContext) {
    let window = window(Section::Skills, cx);
    window
        .update(cx, |view, _, cx| {
            view.discovery.skills = (0..80)
                .map(|index| data::Skill {
                    name: format!("skill-{index:02}"),
                    description: "Example skill".into(),
                    path: format!("/skills/skill-{index:02}/SKILL.md").into(),
                    scope: monocode_core::skills::GLOBAL_SCOPE.into(),
                    provider: "monocode".into(),
                    availability: Ok(Default::default()),
                })
                .collect();
            view.skill_preview = Some(view.discovery.skills[0].path.clone());
            view.skill_preview_text = Some(Ok(skill_document::DocumentData::new("# Skill".into())));
            cx.notify();
        })
        .unwrap();
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    let list = visual.debug_bounds("skills-list-scroll").unwrap();
    visual.simulate_event(ScrollWheelEvent {
        position: list.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-12000.))),
        modifiers: Default::default(),
        touch_phase: TouchPhase::Moved,
    });
    visual.run_until_parked();
    let last = visual.debug_bounds("settings-skill-79").unwrap();
    assert!(last.top() >= list.top() && last.bottom() <= list.bottom());
    visual.simulate_click(last.origin + point(px(18.), px(16.)), Default::default());
    window
        .update(visual, |view, _, _| {
            assert_eq!(
                view.skill_preview.as_ref(),
                Some(&view.discovery.skills[79].path)
            );
        })
        .unwrap();
}

#[gpui::test]
fn skill_availability_saves_project_and_provider_selections_together(cx: &mut TestAppContext) {
    let window = window(Section::Skills, cx);
    let path = std::path::PathBuf::from("/home/test/.agents/skills/review/SKILL.md");
    window
        .update(cx, |view, _, cx| {
            view.ctx.projects = vec![("/project".into(), "Project".into())];
            view.discovery.skills = vec![data::Skill {
                name: "review".into(),
                description: String::new(),
                path: path.clone(),
                scope: "user".into(),
                provider: "agents".into(),
                availability: Ok(Default::default()),
            }];
            cx.notify();
        })
        .unwrap();
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    let click = |visual: &mut VisualTestContext, selector| {
        visual.run_until_parked();
        let control = visual.debug_bounds(selector).expect(selector);
        visual.simulate_click(control.center(), Default::default());
    };
    for control in [
        "skill-availability-action",
        "settings-skill-projects-selected",
        "settings-skill-projects-choice-0",
        "settings-skill-providers-selected",
        "settings-skill-providers-choice-0",
        "settings-save-skill-availability",
    ] {
        click(visual, control);
    }
    visual.run_until_parked();
    window
        .update(visual, |view, _, _| {
            let rule = view
                .prefs
                .skill_availability
                .get(path.to_str().unwrap())
                .unwrap();
            assert_eq!(rule.projects, Some(vec!["/project".into()]));
            assert_eq!(
                rule.providers,
                Some(vec![monocode_core::provider::Kind::Claude.id().into()])
            );
            assert!(view.skill_availability_editor.is_none());
        })
        .unwrap();
}

#[gpui::test]
fn edits_native_mcp_configs_and_skill_files_from_settings(cx: &mut TestAppContext) {
    let project = std::env::temp_dir().join(format!(
        "monocode-settings-files-{}",
        monocode_core::mono::new_id()
    ));
    std::fs::create_dir_all(&project).unwrap();
    let skill = project.join("SKILL.md");
    let config = project.join("mcp.json");
    std::fs::write(&skill, "# Original skill\n").unwrap();
    std::fs::write(&config, r#"{"mcpServers":{"docs":{"command":"node"}}}"#).unwrap();

    let window = window(Section::Skills, cx);
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    for (section, action, path, replacement) in [
        (
            Section::Skills,
            "skill-edit-action",
            &skill,
            "# Updated skill\n",
        ),
        (
            Section::Mcp,
            "mcp-edit-config-0",
            &config,
            r#"{"mcpServers":{"docs":{"command":"deno"}}}"#,
        ),
    ] {
        window
            .update(visual, |view, _, cx| {
                view.selected_project = project.display().to_string();
                view.select_section(section, cx);
                view.discovery_task = None;
                view.discovery_loading = false;
                view.discovery.skills = vec![data::Skill {
                    name: "test skill".into(),
                    description: String::new(),
                    path: skill.clone(),
                    scope: "project".into(),
                    provider: "kiro".into(),
                    availability: Ok(Default::default()),
                }];
                view.discovery.mcp = vec![data::McpServer {
                    name: "docs".into(),
                    provider: "cursor".into(),
                    scope: "project".into(),
                    path: config.clone(),
                    transport: "stdio".into(),
                    status: "Configured".into(),
                }];
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        let button = visual.debug_bounds(action).unwrap();
        visual.simulate_click(button.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |view, _, cx| {
                let editor = view
                    .management
                    .as_ref()
                    .expect("editor should open from the row");
                assert!(!editor.busy);
                assert_eq!(
                    editor.body.read(cx).content.as_ref(),
                    std::fs::read_to_string(path).unwrap()
                );
                editor
                    .body
                    .update(cx, |input, cx| input.set_text(replacement.into(), cx));
                view.submit_management(cx);
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(std::fs::read_to_string(path).unwrap(), replacement);
    }
    std::fs::remove_dir_all(project).unwrap();
}

#[gpui::test]
fn mono_mascot_is_beside_name_and_sidebar_switch_stays_visible(cx: &mut TestAppContext) {
    let window = window(Section::Monos, cx);
    window
        .update(cx, |view, _, cx| {
            view.ctx.monos = vec![MonoSetting {
                id: "layout-mono".into(),
                name: "Big Boss".into(),
                mascot: "ghost".into(),
                color: 0xee99bb,
                projects: vec!["monocode".into(), "mono-web".into()],
                show: false,
                folders: false,
            }];
            cx.notify();
        })
        .unwrap();
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    let mascot = visual.debug_bounds("settings-mono-mascot").unwrap();
    let switch = visual
        .debug_bounds("settings-toggle-mono-sidebar-show")
        .unwrap();
    let reset = visual.debug_bounds("settings-mono-reset").unwrap();
    assert_eq!(mascot.size, size(px(16.), px(16.)));
    assert_eq!(switch.size, size(px(36.), px(20.)));
    let name = visual.debug_bounds("settings-mono-name").unwrap();
    assert!(mascot.right() < name.left());
    assert!(mascot.left() < px(200.));
    assert!(switch.left() > px(800.));
    assert!(switch.right() <= reset.left());
    assert!(reset.right() <= px(1200.));
    assert!((mascot.top() - switch.top()).abs() < px(4.));
    assert!(
        visual
            .debug_bounds("settings-toggle-mono-sidebar-folders")
            .is_none()
    );
    visual.simulate_click(reset.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("settings-management-dialog").is_some());
    window
        .update(visual, |view, window, cx| {
            view.close_management(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.simulate_resize(size(px(700.), px(800.)));
    visual.run_until_parked();
    let switch = visual
        .debug_bounds("settings-toggle-mono-sidebar-show")
        .unwrap();
    assert_eq!(switch.size, size(px(36.), px(20.)));
    assert!(switch.right() <= px(700.));
}
