#[test]
fn fastflowlm_only_explicit_matching_aliases_can_route_companions() {
    let mut s = openai_proxy_snapshot("127.0.0.1:52626".parse().unwrap(), "");
    let id = "openai-upstream";
    let launch = s
        .running
        .get_mut(id)
        .unwrap()
        .launch_config
        .as_mut()
        .unwrap();
    launch.engine_kind = crate::gufo::EngineKind::FastFlowLm;
    launch.fastflowlm.primary_tag = "llama3.2:1b".into();
    launch.fastflowlm.embed = "vec:1b".into();
    launch.fastflowlm.decision = "d3:lite".into();
    s.config.default_instance_id = id.into();
    s.config.strict_model_routing = false;
    for (alias, role) in [("vec", "embedding"), ("judge", "decision")] {
        s.config.routes.push(ProxyRoute {
            model_alias: alias.into(),
            target_instance_id: id.into(),
            target_role: role.into(),
            ..Default::default()
        });
    }
    let resolve = |name: &str, work| {
        super::resolve_proxy_candidates_from(&s.config, &s.instances, &s.running, Some(name), work)
    };
    let candidates = resolve("vec", Some(crate::vector_policy::ModelWorkload::Embedding));
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].upstream_model_id, "vec:1b");
    assert!(!super::flm::supports(
        &candidates[0],
        "/v1/chat/completions"
    ));
    assert!(resolve("unknown", None).is_empty());
    assert!(resolve("vec", Some(crate::vector_policy::ModelWorkload::Reranker)).is_empty());
    let judge = &resolve("judge", None)[0];
    let decoded = super::flm::json_body(
        &super::Bytes::from_static(br#"{"model":"judge","state":"hi"}"#),
        judge,
    )
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&decoded).unwrap(),
        serde_json::json!({"state":"hi"})
    );
    assert!(
        super::flm::json_body(&super::Bytes::from_static(br#"{"backend":"flm"}"#), judge).is_err()
    );
}

#[tokio::test]
async fn fastflowlm_audio_keeps_binary_payload_and_only_one_tag() {
    use super::{Bytes, HeaderMap};
    let mut headers = HeaderMap::new();
    headers.insert(
        "content-type",
        "multipart/form-data; boundary=FLM123".parse().unwrap(),
    );
    let field = b"--FLM123\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\npublic\r\n";
    let file=b"--FLM123\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\n\r\n\x00\xff\x80\r\n--FLM123--\r\n";
    let single = Bytes::from([field.as_slice(), file.as_slice()].concat());
    let form = super::flm::AudioForm::parse(&headers, single)
        .await
        .unwrap();
    let duplicate = Bytes::from([field.as_slice(), field.as_slice(), file.as_slice()].concat());
    assert!(super::flm::AudioForm::parse(&headers, duplicate)
        .await
        .is_err());
    let body = form.encode("whisper-v3:turbo", &mut headers);
    assert!(body.windows(3).any(|part| part == b"\x00\xff\x80"));
    let decoded = super::flm::AudioForm::parse(&headers, body).await.unwrap();
    assert_eq!(decoded.model, "whisper-v3:turbo");
}
