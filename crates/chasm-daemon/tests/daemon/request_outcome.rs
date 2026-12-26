//! What a lead's chat is told of a worker's request: which one a report is
//! on, and who answered it where.

use chasm_model::{ChasmSource, ItemBody, PromptSource, Request, RequestId, Resolution, SessionId};
use chasm_protocol::{
    ActResult, Action, AnsweredBy, FetchBody, FetchError, FetchReq, Rejection, RequestOutcome,
};

use crate::reported_finish::Crew;
use crate::support::wait_until;

/// A worker of the crew's lead that asks for approval in a turn the lead
/// prompted, and its request.
fn asking(crew: &mut Crew) -> (SessionId, RequestId) {
    let (lead, worker) = (crew.lead, crew.worker());
    crew.tell(worker, "approval", Some(lead));
    crew.row(worker, "the request", |s| !s.open_request_ids.is_empty());
    let request = crew.live.live_state(&worker.to_string()).open_requests[0]
        .id
        .clone();
    (worker, request)
}

fn outcome(crew: &mut Crew, session: SessionId, request: &RequestId) -> RequestOutcome {
    match crew.app.fetch(FetchReq::RequestOutcome {
        session,
        request: request.clone(),
        whole: false,
    }) {
        Ok(FetchBody::RequestOutcome(outcome)) => *outcome,
        other => panic!("{other:?}\n{}", crew.live.log()),
    }
}

fn approve(session: SessionId, request: &RequestId, from: Option<SessionId>) -> Action {
    Action::Approve {
        session,
        request: request.clone(),
        mode: None,
        from,
        chat: None,
    }
}

/// The outcome once the agent has taken the answer.
fn answered(crew: &mut Crew, session: SessionId, request: &RequestId) -> RequestOutcome {
    let id = session.to_string();
    let live = &crew.live;
    wait_until("the answer taken", || {
        live.live_state(&id).open_requests.is_empty()
    });
    outcome(crew, session, request)
}

#[test]
fn a_report_on_a_request_names_it() {
    let mut crew = Crew::new();
    let (worker, request) = asking(&mut crew);
    let (lead, live) = (crew.lead.to_string(), &crew.live);
    let expected = PromptSource::Chasm {
        reason: ChasmSource::Report {
            session: worker,
            request: Some(request),
        },
    };
    wait_until("the report on it", || {
        live.timeline(&lead).into_iter().any(|(_, item)| {
            matches!(item.body, ItemBody::UserMessage { source: Some(source), .. } if source == expected)
        })
    });
}

/// The user's answer in the lead's chat is told from one in the worker's
/// own and from an agent's, also after a restart.
#[test]
fn an_outcome_says_who_answered_and_where() {
    let mut crew = Crew::new();
    let lead = crew.lead;
    let (in_lead, first) = asking(&mut crew);
    let open = outcome(&mut crew, in_lead, &first);
    assert_eq!((&open.resolution, open.by), (&None, None));
    let Request::Approval { tool, input, .. } = &open.req else {
        panic!("{open:?}");
    };
    assert_eq!(
        (tool.as_str(), input["command"].as_str()),
        ("Bash", Some("cargo test --workspace"))
    );

    crew.act(Action::Deny {
        session: in_lead,
        request: first.clone(),
        message: None,
        from: None,
        chat: Some(lead),
    });
    let (in_worker, second) = asking(&mut crew);
    crew.act(approve(in_worker, &second, None));
    let (by_agent, third) = asking(&mut crew);
    crew.act(approve(by_agent, &third, Some(lead)));

    let check = |crew: &mut Crew| {
        let denied = answered(crew, in_lead, &first);
        assert!(matches!(denied.resolution, Some(Resolution::Denied { .. })));
        assert_eq!(denied.by, Some(AnsweredBy::Chat { session: lead }));
        let own = answered(crew, in_worker, &second);
        assert!(matches!(own.resolution, Some(Resolution::Approved { .. })));
        assert_eq!(own.by, None);
        let agent = answered(crew, by_agent, &third);
        assert_eq!(agent.by, Some(AnsweredBy::Agent { session: lead }));
    };
    check(&mut crew);
    crew.restart(|_| {});
    check(&mut crew);

    let unknown = crew.app.fetch(FetchReq::RequestOutcome {
        session: in_lead,
        request: RequestId {
            provider: "other".into(),
            ..first.clone()
        },
        whole: false,
    });
    assert_eq!(unknown, Err(FetchError::NotFound {}));
}

/// Answered in the lead's chat and in the worker's own at once, one wins
/// and the other is told so.
#[test]
fn of_two_answers_the_first_wins() {
    let mut crew = Crew::new();
    let lead = crew.lead;
    let (worker, request) = asking(&mut crew);
    crew.act(approve(worker, &request, None));
    let late = crew.app.act(Action::Deny {
        session: worker,
        request: request.clone(),
        message: None,
        from: None,
        chat: Some(lead),
    });
    assert_eq!(
        late,
        ActResult::Rejected {
            reason: Rejection::AlreadyResolved {}
        }
    );
    let outcome = answered(&mut crew, worker, &request);
    assert!(matches!(
        outcome.resolution,
        Some(Resolution::Approved { .. })
    ));
    assert_eq!(outcome.by, None);
}

/// The user's answer in the lead's chat is one of the user's: the turn's
/// later requests aren't reported, as after one in the worker's own.
#[test]
fn an_answer_in_the_lead_s_chat_is_the_user_s() {
    let mut crew = Crew::new();
    let lead = crew.lead;
    let (worker, request) = asking(&mut crew);
    crew.act(Action::Approve {
        session: worker,
        request,
        mode: None,
        from: None,
        chat: Some(lead),
    });
    let agents: i64 = crew
        .live
        .env
        .db()
        .query_row("SELECT count(*) FROM agent_answers", [], |r| r.get(0))
        .unwrap();
    assert_eq!(agents, 0);
}
