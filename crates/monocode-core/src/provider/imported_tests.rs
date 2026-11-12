use super::*;
fn imported(kind: Kind) -> Protocol {
    let source = crate::session_discovery::Source {
        harness: kind.id().into(),
        root: "/fixture/provider".into(),
        account: "default".into(),
        label: "Fixture".into(),
    };
    Protocol::new(Request {
        kind,
        binary: "/bin/false".into(),
        cwd: "/tmp".into(),
        prompt: "do not send to a different thread".into(),
        provider_id: Some("original".into()),
        model: None,
        settings: Settings {
            external_session: Some(crate::session_discovery::Binding {
                source,
                session_id: "original".into(),
                resume_id: "original".into(),
                resumable: true,
            }),
            ..Default::default()
        },
    })
}
#[test]
fn imported_pi_and_omp_reject_wrong_session_before_prompt() {
    for kind in [Kind::Pi, Kind::Omp] {
        let mut p = imported(kind);
        let mut out = Vec::new();
        p.pi_start(&mut out).unwrap();
        out.clear();
        let result=p.frame(json!({"type":"response","id":"native-state","success":true,"data":{"sessionId":"wrong"}}),&mut out);
        assert!(result.unwrap_err().contains("different session"));
        assert!(out.is_empty());
    }
}

#[test]
fn ordinary_pi_and_omp_resume_also_require_the_exact_rewound_session() {
    for kind in [Kind::Pi, Kind::Omp] {
        let mut p = imported(kind);
        p.request.settings.external_session = None;
        p.request.provider_id = Some("rewound".into());
        let mut out = Vec::new();
        p.pi_start(&mut out).unwrap();
        out.clear();
        let result = p.frame(
            json!({"type":"response","id":"native-state","success":true,"data":{"sessionId":"source"}}),
            &mut out,
        );
        assert!(result.unwrap_err().contains("different session"));
        assert!(out.is_empty(), "no prompt may reach the discarded branch");
    }
}
#[test]
fn imported_codex_rejects_missing_or_wrong_thread_without_fresh_start() {
    let mut p = imported(Kind::Codex);
    let mut out = Vec::new();
    assert!(p
        .frame(
            json!({"id":2,"error":{"message":"thread not found"}}),
            &mut out
        )
        .is_err());
    assert!(out.is_empty());
    assert!(p
        .frame(json!({"id":2,"result":{"thread":{"id":"wrong"}}}), &mut out)
        .is_err());
    assert!(out.is_empty());
}
#[test]
fn preview_only_never_starts_a_provider_process() {
    let mut request = imported(Kind::Cursor).request;
    request
        .settings
        .external_session
        .as_mut()
        .unwrap()
        .resumable = false;
    let e = run(request, Arc::new(AtomicBool::new(false)), |_| Ok(())).unwrap_err();
    assert!(e.contains("read-only preview"));
}
