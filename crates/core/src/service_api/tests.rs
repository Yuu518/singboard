use super::*;
use crate::settings::Endpoint;
use std::collections::BTreeMap;

#[test]
fn editing_a_clash_backend_preserves_its_service_api_and_switching_cancels_subscriptions() {
    crate::runtime().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let a = Endpoint {
            id: "a".into(),
            url: "http://localhost:9090".into(),
            ..Default::default()
        };
        let b = Endpoint {
            id: "b".into(),
            url: "https://router.test".into(),
            ..Default::default()
        };
        Settings::edit(dir.path(), |s| {
            s.clash_apis = vec![a, b];
            s.active_clash_api_id = "a".into();
            Ok(())
        })
        .unwrap();
        let mut api = ServiceApi::new(dir.path().into());
        let conn = Connection {
            url: "https://rpc.test:8443".into(),
            secret: "service-secret".into(),
            ..Default::default()
        };
        api.execute(Command::Configure {
            backend_id: "a".into(),
            connection: Some(conn.clone()),
        })
        .await
        .unwrap();
        let binding = Binding::active(dir.path()).unwrap();
        let fields = BTreeMap::from([
            ("id".into(), "a".into()),
            ("url".into(), "https://new-clash.test".into()),
            ("secret".into(), "clash-secret".into()),
            ("name".into(), "Updated".into()),
        ]);
        crate::tools::run(dir.path(), "save_api", &fields)
            .await
            .unwrap();
        assert!(!binding.cancel.is_cancelled());
        assert!(
            Settings::load(dir.path())
                .unwrap()
                .active()
                .unwrap()
                .service_api
                .as_ref()
                == Some(&conn)
        );
        assert_eq!(
            api.execute(Command::Discover).await.unwrap(),
            json!([{"serviceTag":"","url":"https://rpc.test:8443"}])
        );
        Settings::select_endpoint(dir.path(), "b").unwrap();
        assert!(binding.cancel.is_cancelled());
        assert_eq!(
            api.execute(Command::Connect { service_tag: None })
                .await
                .unwrap_err()
                .code,
            "notConfigured"
        );
    });
}

#[test]
fn local_discovery_distinguishes_multiple_listeners_and_leaves_remote_backends_unbound() {
    crate::runtime().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"services":[{"type":"api","tag":"v4","listen":"0.0.0.0","listen_port":1234,"secret":"hidden"},{"type":"api","tag":"v6","listen":"::","listen_port":443,"tls":{"enabled":true}},],}"#).unwrap();
        Settings::edit(dir.path(), |s| {
            s.config_path = path.to_str().unwrap().to_owned();
            s.native_root_enabled = true;
            s.clash_apis = vec![Endpoint {id:"local".into(),url:"http://127.0.0.1:9090".into(), ..Default::default()},
                Endpoint{id:"remote".into(),url:"https://remote.test".into(), ..Default::default()}];
            Ok(())
        }).unwrap();
        let mut api = ServiceApi::new(dir.path().into());
        assert_eq!(api.execute(Command::Discover).await.unwrap(), json!([
            {"serviceTag":"v4","url":"http://127.0.0.1:1234"},
            {"serviceTag":"v6","url":"https://[::1]:443"}
        ]));
        assert_eq!(api.execute(Command::Connect {service_tag:None}).await.unwrap_err().code, "selectService");
        Settings::select_endpoint(dir.path(), "remote").unwrap();
        assert_eq!(api.execute(Command::Discover).await.unwrap(),json!([]));
    });
}

#[test]
fn a_broken_transport_is_retryable_and_a_server_error_is_preserved() {
    let error = Status::from_error(Box::new(std::io::Error::other("closed")));
    assert_eq!(ApiError::from(error).code, "unavailable");
    assert_eq!(
        ApiError::from(Status::unknown("backend error")).code,
        "rpcError"
    );
    assert_eq!(
        ApiError::from(Status::unimplemented("old core")).code,
        "unsupported"
    );
}

#[test]
fn draining_a_finished_subscription_releases_its_handle() {
    crate::runtime().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        Settings::edit(dir.path(), |s| {
            s.clash_apis = vec![Endpoint {
                id: "local".into(),
                url: "http://localhost:9090".into(),
                ..Default::default()
            }];
            s.active_clash_api_id = "local".into();
            Ok(())
        }).unwrap();
        let mut api = ServiceApi::new(dir.path().into());
        let (endpoint, auth) = Connection {
            url: "http://127.0.0.1:1".into(),
            ..Default::default()
        }.transport().unwrap();
        let client = Client::new(tonic::service::interceptor::InterceptedService::new(
            endpoint.connect_lazy(),
            auth,
        ));
        api.session = Some((Binding::active(dir.path()).unwrap(), client.clone()));
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        api.streams.insert(1, Subscription::start(client, Feed::Status, cancel));
        timeout(Duration::from_secs(2), async {
            loop {
                let batch = api.execute(Command::Drain { handle: 1 }).await.unwrap();
                if batch["finished"] == true {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }).await.unwrap();
        assert!(api.streams.is_empty());
        api.execute(Command::Close { handle: 1 }).await.unwrap();
    });
}

#[test]
fn queued_share_rejects_other_backend_with_same_service_tag_before_connecting() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = |name: &str| Endpoint {
        id: name.into(),
        url: format!("https://{name}.test"),
        service_api: Some(Connection { url: "invalid".into(), ..Default::default() }),
        ..Default::default()
    };
    Settings::edit(dir.path(), |s| {
        s.clash_apis = vec![endpoint("a"), endpoint("b")];
        s.active_clash_api_id = "a".into();
        Ok(())
    }).unwrap();
    let mut api = ServiceApi::new(dir.path().into());
    let services = crate::runtime().block_on(api.execute(Command::DiscoverShare)).unwrap();
    let original = services[0]["bindingId"].as_str().unwrap();
    assert_eq!(services[0]["serviceTag"], "");
    Settings::select_endpoint(dir.path(), "b").unwrap();
    let changed = crate::runtime().block_on(api.execute(Command::DiscoverShare)).unwrap();
    assert_ne!(original, changed[0]["bindingId"].as_str().unwrap());
    let cmd: Command = serde_json::from_value(json!({
        "op": "connectShare", "expectedBinding": original, "serviceTag": ""
    })).unwrap();
    let err = crate::runtime().block_on(api.execute(cmd)).unwrap_err();
    assert_eq!(err.code, "backendChanged");
}

#[test]
fn only_the_active_service_target_invalidates_connections() {
    let mut prefs = Settings::default();
    prefs.clash_apis.push(Endpoint { id: "local".into(), url: "http://127.0.0.1:9090".into(), ..Default::default() });
    prefs.active_clash_api_id = "local".into();
    prefs.config_path = "A.json".into();
    let original = Target::active(&prefs);
    prefs.glass_tint = Some(0.5);
    assert!(Target::active(&prefs) == original);
    prefs.config_path = "B.json".into();
    assert!(Target::active_with(&prefs, |_| Some("A.json".into())) == original);
    assert!(Target::active(&prefs) != original);
    prefs.active_clash_api_id = "other".into();
    prefs.clash_apis.push(Endpoint { id: "other".into(), url: "http://127.0.0.1:9090".into(), ..Default::default() });
    assert!(Target::active_with(&prefs, |_| Some("A.json".into())) != original);
}

#[test]
fn upload_rechecks_endpoint_and_recipient_capability() {
    let mut ep = TailscaleEndpointStatus {
        endpoint_tag: "a".into(),
        can_share_files: true,
        user_groups: vec![TailscaleUserGroup {
            peers: vec![TailscalePeer { stable_id: "b".into(), can_receive_files: true, ..Default::default() }],
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(upload_allowed(&ep, "b"));
    assert!(!upload_allowed(&ep, "other"));
    ep.can_share_files = false;
    assert!(!upload_allowed(&ep, "b"));
    ep.can_share_files = true;
    ep.user_groups[0].peers[0].can_receive_files = false;
    assert!(!upload_allowed(&ep, "b"));
}
