//! An external contract probe with one dependency, the packaged SDK.
//! Wire examples belong here. The host has no knowledge of these formats.
use streaming_host_sdk::{
    client::*,
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    settings::{Field, FieldKind, Schema},
};

#[derive(Default)]
pub struct Probe {
    sample: std::sync::Mutex<(u64, Vec<u8>)>,
}

impl Protocol for Probe {
    fn manifest(&self) -> Manifest {
        let mut m = Manifest {
            query: [
                "audience",
                "gameKey",
                "nonce",
                "bytes",
                "sampleRepair",
                "expectedAppId",
            ]
            .map(String::from)
            .into(),
            announcements: vec![("PyroshineConditionalCancel".into(), "1".into())],
            cancel_app_key: Some("expectedAppId".into()),
            target_key: Some("gameKey".into()),
            viewer: Some(ViewerBinding {
                field: "audience".into(),
                ordinary: "0".into(),
                view_only: "1".into(),
            }),
            catalog_fields: vec!["category".into()],
            ..Default::default()
        };
        let text = |key, label| {
            Field::new(
                key,
                label,
                FieldKind::Text {
                    default: String::new(),
                    max_length: 128,
                },
            )
        };
        m.application = Some(
            Schema::from_fields(
                "Example titles",
                [
                    text("category", "Public category"),
                    text("launch_note", "Local preference"),
                ],
            )
            .unwrap(),
        );
        m.device.schema = Some(
            Schema::from_fields(
                "Probe",
                [
                    ("library", "Read visible titles"),
                    ("edit_sample", "Edit the shared sample"),
                    ("sample_data", "Exchange test data"),
                    ("read_access", "Read available operations"),
                    ("initial", "Apply launch preferences"),
                    ("hide_catalog", "Hide titles"),
                    ("block_video", "Disable streaming"),
                ]
                .map(|(k, label)| Field::new(k, label, FieldKind::Boolean { default: false })),
            )
            .unwrap(),
        );
        let rule = |operation: &str, field: &str, required: bool| Rule {
            operation: operation.into(),
            field: field.into(),
            require: Check::Equals(required.into()),
        };
        m.device.rules = vec![
            rule(operations::VIEW, "block_video", false),
            rule(operations::CATALOG, "hide_catalog", false),
            rule(operations::VIDEO_PLAN, "initial", true),
        ];
        for (op, source, max_body, max_reply) in [
            (
                "probe.list",
                Source::Get("/example/titles".into()),
                0,
                MAX_BODY,
            ),
            (
                "probe.lookup",
                Source::Post("/example/detail".into()),
                512,
                2048,
            ),
        ] {
            m.device.rules.push(rule(op, "library", true));
            m.routes.push(Route {
                operation: op.into(),
                source,
                max_body,
                scope: Scope::Paired,
                target: Target::Library { max_reply },
            });
        }
        m.device
            .rules
            .push(rule("probe.access", "read_access", true));
        m.routes.push(Route {
            operation: "probe.access".into(),
            source: Source::Get("/example/access".into()),
            scope: Scope::Paired,
            max_body: 0,
            target: Target::Availability,
        });
        for (op, source, max_body, headers) in [
            (
                "probe.upload",
                Source::Post("/example/parts/{ticket}".into()),
                MAX_BODY,
                ObjectHeaders {
                    request_choices: [
                        (
                            "X-Clipboard-Error".into(),
                            vec!["gone".into(), "changed".into(), "io".into()],
                        ),
                        (
                            "X-Clipboard-Mime".into(),
                            vec!["image/png".into(), "text/plain;charset=utf-8".into()],
                        ),
                    ]
                    .into(),
                    ..Default::default()
                },
            ),
            (
                "probe.download",
                Source::Get("/api/network/probe".into()),
                0,
                ObjectHeaders {
                    response_numbers: vec!["X-Bandwidth-Probe-Version".into()],
                    echo_query: Some(QueryEcho {
                        field: "nonce".into(),
                        header: "X-Bandwidth-Probe-Nonce".into(),
                    }),
                    ..Default::default()
                },
            ),
        ] {
            m.device.rules.push(rule(op, "sample_data", true));
            m.routes.push(Route {
                source,
                operation: op.into(),
                max_body,
                scope: Scope::Paired,
                target: Target::Object {
                    max_reply: MAX_BODY,
                    headers: Some(Box::new(headers)),
                },
            });
        }
        let sample = "/example/sample";
        for (operation, source, max_body) in [
            ("probe.replace", Source::Put(sample.into()), 8),
            ("probe.remove", Source::Delete(sample.into()), 0),
        ] {
            m.device.rules.push(rule(operation, "edit_sample", true));
            m.routes.push(Route {
                source,
                operation: operation.into(),
                max_body,
                scope: Scope::Paired,
                target: Target::Object {
                    max_reply: 128,
                    headers: Some(Box::new(ObjectHeaders {
                        request_numbers: vec!["If-Match".into()],
                        ..Default::default()
                    })),
                },
            });
        }
        m
    }

    fn interpret(&self, _: &Request, _: &Logger, d: &mut Decision) -> Profile {
        d.fulfill(Profile {
            active: true,
            selection: Selection {
                allow_viewers: true,
                resize_stream: true,
                resume_matching: true,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    fn plan(&self, launch: &Launch, _: &Logger, d: &mut Decision) -> Plan {
        let mut plan = Plan::default();
        if launch.fields.get("sampleRepair").is_some_and(|v| v == "1") {
            let binding = NegotiatedValue {
                channel: "sample.repair".into(),
                key: "x-ml-video.fecPercent".into(),
            };
            plan.channels.push(Channel {
                name: binding.channel.clone(),
                require: vec![Agreement::Unsigned {
                    key: binding.key.clone(),
                    min: 5,
                    max: 50,
                }],
                ..Default::default()
            });
            plan.repair_from = Some(binding);
            plan.rates.push(RateRule {
                minimum_millihz: 15_000,
                maximum_millihz: 120_000,
                encoding: EncodingRate::Announced,
                budget_multiplier: 1,
                fractional_only: false,
            });
        }
        d.fulfill(plan)
    }

    fn discovery(&self, f: &DiscoveryFacts, _: &Logger, d: &mut Decision) -> Discovery {
        let mut reply = Discovery::ordinary(f);
        if f.available.contains("probe.access") {
            reply.fields.push((
                "SampleAccess".into(),
                f.available.iter().cloned().collect::<Vec<_>>().join(","),
            ));
        }
        if let Some(live) = f.live {
            reply.fields.extend([
                (
                    "SampleLive".into(),
                    live.format.encoding_millihz.to_string(),
                ),
                ("SampleOwner".into(), u8::from(live.owned).to_string()),
                ("SamplePeers".into(), live.viewers.to_string()),
            ]);
        }
        d.fulfill(reply)
    }

    fn page(&self, page: &Page, _: &Logger, d: &mut Decision) -> Vec<Row> {
        d.fulfill(
            page.entries
                .iter()
                .map(|entry| {
                    let mut row = Row::from(entry);
                    if let Some(category) = page
                        .details
                        .get(&entry.id)
                        .and_then(|m| m.fields.get("category"))
                        .and_then(Json::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        row.fields.push(("SampleCategory".into(), category.into()));
                    }
                    row
                })
                .collect(),
        )
    }

    fn action(&self, r: &ActionRequest, logger: &Logger, d: &mut Decision) -> Action {
        let problem = |d: &mut Decision, status, message: &'static str| {
            *d = Decision::explained(
                logger,
                Warning::new(
                    "Example lookup skipped",
                    message,
                    "No titles are returned for this request",
                )
                .for_operation("client.action", FailureAction::Degrade),
            );
            Action::Problem {
                status,
                body: json!({"error":message}),
            }
        };
        if r.operation == "probe.access" {
            return d.fulfill(Action::Respond(Response::json(&json!(r.available))));
        }
        assert!(r.available.is_empty(), "unexpected availability projection");
        if r.operation == "probe.upload" {
            return d.fulfill(Action::Respond(Response::json(&json!({
                "choices": r.choices, "bytes": r.body.len(), "ticket": r.parameters["ticket"]
            }))));
        }
        assert!(r.choices.is_empty(), "unexpected header choices");
        if r.operation == "probe.download" {
            let Some(count) = r
                .fields
                .get("bytes")
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|v| (1..=MAX_BODY).contains(v))
            else {
                *d = Decision::explained(
                    logger,
                    Warning::new(
                        "Sample download declined",
                        "The requested size is missing or outside the sample limit",
                        "No sample bytes are returned",
                    )
                    .for_operation("client.action", FailureAction::Degrade),
                );
                return Action::Problem {
                    status: ProblemStatus::BadRequest,
                    body: json!({"error":"invalid_size"}),
                };
            };
            let mut response = Response::new(Content::Binary, vec![b'x'; count]);
            response
                .numbers
                .insert("X-Bandwidth-Probe-Version".into(), 1);
            return d.fulfill(Action::Respond(response));
        }
        if matches!(r.operation.as_str(), "probe.replace" | "probe.remove") {
            // The host checks framing. Only the resource owner can compare
            // and apply in a single operation.
            let mut sample = self.sample.lock().unwrap();
            if r.numbers.get("If-Match") != Some(&sample.0) {
                *d = Decision::explained(
                    logger,
                    Warning::new(
                        "Sample revision conflict",
                        "The supplied revision does not match the stored revision",
                        "The shared sample remains unchanged",
                    )
                    .for_operation("client.action", FailureAction::Degrade),
                );
                return Action::Problem {
                    status: ProblemStatus::Conflict,
                    body: json!({"revision":sample.0}),
                };
            }
            let previous = std::mem::replace(&mut sample.1, r.body.clone());
            sample.0 += 1;
            let mut response = Response::json(&json!({"previous":previous}));
            response.etag = Some(sample.0.to_string());
            return d.fulfill(Action::Respond(response));
        }
        let Some(page) = r
            .catalog
            .as_ref()
            .filter(|p| p.offset == 0 && p.total == p.entries.len())
        else {
            return problem(d, ProblemStatus::Unavailable, "Incomplete catalog");
        };
        let result = if r.operation == "probe.list" {
            json!(page)
        } else {
            let input = r.json().unwrap_or_default();
            let Some(key) = input["key"].as_str() else {
                return problem(d, ProblemStatus::BadRequest, "Missing key");
            };
            let Some(entry) = page.entries.iter().find(|e| e.uuid == key) else {
                return problem(d, ProblemStatus::NotFound, "No matching title");
            };
            json!({"name":entry.name})
        };
        d.fulfill(Action::Respond(Response::json(&result)))
    }
}

pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    streaming_host_sdk::client::worker::router(Probe::default())?.publish()?;
    Ok(())
}
