//! Provider-initiated requests use the same controller-only channel as MCP
//! discovery. The shim owns the original envelope across daemon restarts.
use super::{BrowserAuth, FetchBody, FetchError, RunState, SessionId, Shared, Value, failed, json};
use chasm_model::{Request, RequestId};
use chasm_protocol::interaction::{Decision, Kind, Prompt, fields, valid};

pub(crate) fn interaction(
    shared: &Shared,
    session: SessionId,
    request: RequestId,
    decision: Decision,
    expires: std::time::SystemTime,
    disconnected: impl Fn() -> bool,
) -> Result<FetchBody, FetchError> {
    let session = session.to_string();
    let run = request.run;
    let key = (session.clone(), run.0.to_string());
    let link = shared.state().conns.get(&key).cloned().ok_or_else(failed)?;
    if !link
        .features
        .contains(chasm_shim_protocol::Features::INTERACTIONS)
    {
        return Err(failed());
    }
    let controls = &link.mcp;
    // The shim answers these directly, even while the provider is
    // waiting for consent and cannot answer a status poll.
    let call = |v| {
        if disconnected() || expires <= std::time::SystemTime::now() {
            return Err(failed());
        }
        controls.call_while_connected(&link, v, &disconnected)
    };
    let handle = &request.provider;
    let live = shared.engine.live(&session).map_err(|_| failed())?;
    if live.run != (RunState::Running { run })
        || !live
            .open_requests
            .iter()
            .any(|r| r.id == request && matches!(r.req, Request::Interactive {}))
    {
        return Err(failed());
    }
    let frame = call(json!({"chasm_interaction":handle}))?;
    let p = &frame["params"];
    let current = frame["type"] == "control_request"
        || (p["threadId"]
            .as_str()
            .is_some_and(|id| Some(id) == live.ready_session(run))
            && (p["turnId"]
                .as_str()
                .is_some_and(|id| Some(id) == live.native_turn.as_deref())
                || (p["turnId"].is_null() && frame["method"] == "mcpServer/elicitation/request")));
    let prompt = current
        .then(|| describe(&frame))
        .flatten()
        .unwrap_or_else(|| Prompt {
            title: "Unable to show this request".into(),
            message: "The request is invalid or no longer current.".into(),
            detail: Value::Null,
            kind: Kind::Invalid,
        });
    let mut body = FetchBody::Interaction {
        prompt: None,
        browser: None,
    };
    match decision {
        Decision::Inspect => {
            body = FetchBody::Interaction {
                prompt: Some(Box::new(prompt)),
                browser: None,
            }
        }
        Decision::Open if matches!(prompt.kind, Kind::Browser) => {
            body = FetchBody::Interaction {
                prompt: None,
                browser: Some(destination(params(&frame)).ok_or_else(failed)?),
            }
        }
        _ => {
            let (outcome, reply) = answer(&frame, &prompt.kind, decision).ok_or_else(failed)?;
            // A queued answer must expire before the private RPC times out.
            let expires_us = expires
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| failed())?
                .as_micros();
            call(
                json!({"chasm_interaction":handle,"outcome":outcome,"reply":reply,"expires_us":expires_us}),
            )?;
        }
    }
    Ok(body)
}

fn params(frame: &Value) -> &Value {
    if frame["type"] == "control_request" {
        &frame["request"]
    } else {
        &frame["params"]
    }
}

fn destination(p: &Value) -> Option<BrowserAuth> {
    let url = BrowserAuth::try_from(p["url"].as_str()?.to_owned()).ok()?;
    (!url.is_callback()).then_some(url)
}

fn valid_entry(entry: &Value) -> bool {
    let path = &entry["path"];
    let pair = |v: &Value| v.as_object().is_some_and(|o| o.len() == 2);
    let named = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    pair(entry)
        && pair(path)
        && matches!(entry["access"].as_str(), Some("read" | "write" | "deny"))
        && match path["type"].as_str() {
            Some("path") => named(&path["path"]),
            Some("glob_pattern") => named(&path["pattern"]),
            Some("special") => named(&path["value"]["kind"]),
            _ => false,
        }
}

fn valid_file_system(value: &Value) -> bool {
    let Some(fs) = value.as_object() else {
        return false;
    };
    let path = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    fs.values()
        .any(|v| v.as_array().is_some_and(|a| !a.is_empty()))
        && fs.iter().all(|(key, v)| match key.as_str() {
            "read" | "write" => v.is_null() || v.as_array().is_some_and(|a| a.iter().all(path)),
            "entries" => v.is_null() || v.as_array().is_some_and(|a| a.iter().all(valid_entry)),
            "globScanMaxDepth" => v.is_null() || v.as_u64().is_some_and(|n| n > 0),
            _ => false,
        })
}

fn valid_permissions(profile: &serde_json::Map<String, Value>) -> bool {
    (profile.get("network").is_some_and(|v| v["enabled"] == true)
        || profile.get("fileSystem").is_some_and(Value::is_object))
        && profile.iter().all(|(key, value)| match key.as_str() {
            "network" => {
                value.is_null()
                    || (value["enabled"].is_boolean()
                        && value.as_object().is_some_and(|o| o.len() == 1))
            }
            "fileSystem" => value.is_null() || valid_file_system(value),
            _ => false,
        })
}

fn describe(frame: &Value) -> Option<Prompt> {
    let p = params(frame);
    if frame["method"] == "item/permissions/requestApproval" {
        let profile = p["permissions"].as_object()?;
        if !valid_permissions(profile) {
            return None;
        }
        let mut detail = json!({"Permissions":profile});
        for (label, key) in [
            ("Working directory", "cwd"),
            ("Environment", "environmentId"),
        ] {
            if let Some(value) = p[key].as_str().filter(|s| !s.is_empty()) {
                detail[label] = json!(value);
            }
        }
        return Some(Prompt {
            title: "Allow additional permissions?".into(),
            message: p["reason"].as_str().unwrap_or_default().into(),
            detail,
            kind: Kind::Permissions,
        });
    }
    let claude = frame["type"] == "control_request";
    if claude && p["subtype"] == "request_user_dialog" {
        let payload = &p["payload"];
        let (title, message, choices) = match p["dialog_kind"].as_str()? {
            "resume_return" => (
                "Resume session",
                format!(
                    "This session has about {:.0} tokens. Compact the history before resuming?",
                    payload["estimatedTokens"].as_f64()?
                ),
                vec![
                    ("compact", "Compact"),
                    ("continue", "Keep full history"),
                    ("dismiss", "Dismiss"),
                    ("never", "Never ask again"),
                ],
            ),
            "refusal_fallback_prompt" => {
                let model = |key: &str| payload[key].as_str().filter(|s| !s.trim().is_empty());
                let mut message = format!(
                    "{} declined this request. Retry with {}?",
                    model("originalModel")?,
                    model("fallbackModel")?
                );
                if let Some(guidance) = payload["guidanceText"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                {
                    message.push_str("\n\n");
                    message.push_str(guidance);
                }
                (
                    "Try another model?",
                    message,
                    vec![
                        ("retry_fallback", "Retry with fallback"),
                        ("edit_prompt", "Edit prompt"),
                    ],
                )
            }
            _ => return None,
        };
        return Some(Prompt {
            title: title.into(),
            message,
            detail: Value::Null,
            kind: Kind::Dialog(
                choices
                    .into_iter()
                    .map(|(key, label)| (key.into(), label.into()))
                    .collect(),
            ),
        });
    }
    let server = p[if claude {
        "mcp_server_name"
    } else {
        "serverName"
    }]
    .as_str()?;
    if server.trim().is_empty() {
        return None;
    }
    if p["mode"] == "url" {
        let url = destination(p)?;
        let origin = url.origin();
        return Some(Prompt {
            title: format!("Open a page for {server}?"),
            message: origin,
            detail: Value::Null,
            kind: Kind::Browser,
        });
    }
    if p.get("mode").is_some() && p["mode"] != "form" || !p["url"].is_null() {
        return None;
    }
    let schema = &p[if claude {
        "requested_schema"
    } else {
        "requestedSchema"
    }];
    let meta = &p["_meta"];
    let message = p["message"].as_str()?.to_owned();
    let tool = !claude && meta["codex_approval_kind"] == "mcp_tool_call";
    let fields = if schema.is_null() && (claude || tool) {
        vec![]
    } else {
        fields(schema)?
    };
    if tool && fields.is_empty() {
        let name = meta["tool_name"].as_str().unwrap_or("tool");
        return Some(Prompt {
            title: format!("Allow {server} · {name}?"),
            message,
            detail: meta["tool_params"].clone(),
            kind: Kind::Tool,
        });
    }
    Some(Prompt {
        title: format!("Request from {server}"),
        message,
        detail: Value::Null,
        kind: Kind::Form(fields),
    })
}

fn answer(frame: &Value, kind: &Kind, decision: Decision) -> Option<(&'static str, Value)> {
    let outcome = match decision {
        Decision::Decline => "decline",
        Decision::Cancel => "cancel",
        _ => "accept",
    };
    let p = params(frame);
    if matches!(decision, Decision::Cancel)
        || (matches!(decision, Decision::Decline)
            && (matches!(kind, Kind::Tool)
                || frame["method"] == "item/permissions/requestApproval"))
    {
        return Some((
            outcome,
            chasm_run::interaction::cancel(frame, chasm_run::interaction::Cancellation::User),
        ));
    }
    let response = if frame["method"] == "item/permissions/requestApproval" {
        match (kind, decision) {
            (Kind::Permissions, Decision::Allow) => {
                json!({"permissions":p["permissions"],"scope":"turn"})
            }
            (Kind::Permissions, Decision::AllowSession) => {
                json!({"permissions":p["permissions"],"scope":"session"})
            }
            _ => return None,
        }
    } else if frame["type"] == "control_request" && p["subtype"] == "request_user_dialog" {
        match (kind, decision) {
            (Kind::Dialog(options), Decision::Choose(result))
                if options.iter().any(|(id, _)| id == &result) =>
            {
                json!({"behavior":"completed","result":result})
            }
            _ => return None,
        }
    } else {
        match (kind, decision) {
            (Kind::Form(fields), Decision::Submit(content)) if valid(fields, &content) => {
                json!({"action":"accept","content":content})
            }
            (Kind::Browser, Decision::Opened(url)) if destination(p).as_ref() == Some(&url) => {
                json!({"action":"accept"})
            }
            (Kind::Tool, Decision::Allow) => json!({"action":"accept","content":null,"_meta":null}),
            (_, Decision::Decline) => json!({"action":outcome}),
            _ => return None,
        }
    };
    let reply = if frame["type"] == "control_request" {
        json!({"type":"control_response","response":{"request_id":frame["request_id"],"subtype":"success","response":response}})
    } else {
        json!({"id":frame["id"],"result":response})
    };
    Some((outcome, reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_handoff_for_the_requested_destination_can_accept_a_url() {
        let frame = json!({"id":"url","method":"mcpServer/elicitation/request","params":{"serverName":"docs","mode":"url","url":"https://example.invalid/login?state=secret","message":"secret","elicitationId":"42"}});
        let prompt = describe(&frame).unwrap();
        assert!(!serde_json::to_string(&prompt).unwrap().contains("secret"));
        assert!(answer(&frame, &prompt.kind, Decision::Allow).is_none());
        assert!(
            answer(
                &frame,
                &prompt.kind,
                Decision::Opened(
                    BrowserAuth::try_from("https://example.invalid/login".to_owned()).unwrap()
                )
            )
            .is_none()
        );
        let (_, reply) = answer(
            &frame,
            &prompt.kind,
            Decision::Opened(destination(params(&frame)).unwrap()),
        )
        .unwrap();
        assert_eq!(reply, json!({"id":"url","result":{"action":"accept"}}));
    }

    #[test]
    fn permission_denial_and_cancellation_never_return_the_profile() {
        let profile = json!({"network":{"enabled":true},"fileSystem":{"read":["/fixture"]}});
        let frame = json!({"id":"8","method":"item/permissions/requestApproval","params":{"permissions":profile,"reason":"read fixtures","cwd":"/fixture"}});
        let prompt = describe(&frame).unwrap();
        assert_eq!(prompt.detail["Permissions"], profile);
        assert!(prompt.detail.get("Environment").is_none());
        for decision in [Decision::Decline, Decision::Cancel] {
            let (_, reply) = answer(&frame, &prompt.kind, decision).unwrap();
            assert_eq!(
                reply,
                json!({"id":"8","result":{"scope":"turn","permissions":{}}})
            );
        }
        let (_, reply) = answer(&frame, &prompt.kind, Decision::Allow).unwrap();
        assert_eq!(
            reply,
            json!({"id":"8","result":{"scope":"turn","permissions":profile}})
        );
        assert!(answer(&frame, &Kind::Invalid, Decision::Allow).is_none());
        assert!(answer(&frame, &Kind::Invalid, Decision::AllowSession).is_none());
        assert_eq!(
            answer(&frame, &prompt.kind, Decision::AllowSession)
                .unwrap()
                .1,
            json!({"id":"8","result":{"scope":"session","permissions":profile}})
        );
        assert!(
            answer(
                &frame,
                &prompt.kind,
                Decision::Submit(json!({"network":{"enabled":true}}))
            )
            .is_none()
        );
    }

    #[test]
    fn tagged_tool_approvals_do_not_persist_and_are_not_empty_form_submissions() {
        let frame = json!({"id":8,"method":"mcpServer/elicitation/request","params":{"serverName":"docs","message":"Run?","mode":"form","_meta":{"codex_approval_kind":"mcp_tool_call","tool_name":"write","tool_params":{"path":"name"},"persist":["session"]},"requestedSchema":{"type":"object","properties":{}}}});
        let prompt = describe(&frame).unwrap();
        assert_eq!(prompt.detail["path"], "name");
        assert!(answer(&frame, &prompt.kind, Decision::AllowSession).is_none());
        assert!(answer(&frame, &prompt.kind, Decision::Submit(json!({}))).is_none());
        assert_eq!(
            answer(&frame, &prompt.kind, Decision::Allow).unwrap().1,
            json!({"id":8,"result":{"action":"accept","content":null,"_meta":null}})
        );
        assert_eq!(
            answer(&frame, &prompt.kind, Decision::Decline).unwrap().1["result"]["action"],
            "cancel"
        );
    }

    #[test]
    fn codex_ignores_claude_subtype_and_rejects_malformed_permissions() {
        let frame = json!({"id":1,"method":"mcpServer/elicitation/request","params":{"subtype":"request_user_dialog"}});
        assert_eq!(
            answer(&frame, &Kind::Invalid, Decision::Cancel).unwrap().1["result"],
            json!({"action":"cancel"})
        );
    }

    #[test]
    fn malformed_permissions_are_not_offered() {
        for profile in [
            json!({"fileSystem":{"entries":[{"access":"read","extra":true,"path":{"type":"path","path":"  "}}]}}),
            json!({"network":{"enabled":false}}),
            json!({"network":{}}),
            json!({"network":{"enabled":true},"fileSystem":"invalid"}),
        ] {
            assert!(describe(&json!({"method":"item/permissions/requestApproval","params":{"permissions":profile}})).is_none());
        }
    }

    #[test]
    fn callback_hosts_cover_all_loopback_addresses() {
        assert!(destination(&json!({"url":"http://127.0.0.2/cb?code=SECRET"})).is_none());
    }

    #[test]
    fn explicit_null_mode_is_not_a_supported_wire_mode() {
        let frame = json!({"id":1,"method":"mcpServer/elicitation/request","params":{"serverName":"docs","message":"Continue?","mode":null,"requestedSchema":{"type":"object","properties":{}}}});
        assert!(describe(&frame).is_none());
    }

    #[test]
    fn malformed_modes_and_unsafe_urls_cannot_be_approved() {
        for p in [
            json!({"mode":"url","url":"file:///tmp/x"}),
            json!({"mode":"url","url":"http://localhost/cb?code=sensitive"}),
            json!({"mode":"future"}),
            json!({"mode":"form","requestedSchema":{"type":"object","properties":{},"required":["missing"]}}),
        ] {
            let mut frame = json!({"id":1,"method":"mcpServer/elicitation/request","params":p});
            frame["params"]["message"] = json!("Continue?");
            frame["params"]["serverName"] = json!("docs");
            assert!(describe(&frame).is_none());
        }
    }
}
