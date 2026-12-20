//! Router-originated checks. A caller can only choose a fixed public profile,
//! never a URL, arbitrary headers or a different outbound.
use super::*;
use observed::Request;

struct Target {
    id: &'static str,
    host: &'static str,
    request: Request,
}

struct Profile {
    id: &'static str,
    label: &'static str,
    targets: &'static [Target],
}

// Keep the order and public fields in sync with diagnostics/service_probe.uc.
const PROFILES: &[Profile] = &[
    Profile {
        id: "openai",
        label: "OpenAI",
        targets: &[Target {
            id: "api",
            host: "api.openai.com",
            // Reaching the authentication requirement is the expected result.
            request: Request {
                path: "/v1/models",
                max_bytes: Some(16384),
                expect: &[401],
            },
        }],
    },
    Profile {
        id: "youtube",
        label: "YouTube",
        targets: &[
            Target {
                id: "site",
                host: "www.youtube.com",
                request: Request {
                    path: "/",
                    max_bytes: None,
                    expect: &[200, 301, 302, 303, 307, 308],
                },
            },
            Target {
                id: "thumbnail",
                host: "i.ytimg.com",
                request: Request {
                    path: "/vi/jNQXAC9IVRw/default.jpg",
                    max_bytes: Some(65536),
                    expect: &[200],
                },
            },
            Target {
                id: "api",
                host: "youtubei.googleapis.com",
                request: Request {
                    path: "/generate_204",
                    max_bytes: None,
                    expect: &[204],
                },
            },
        ],
    },
];

fn verdict(https: &Value) -> &str {
    match https["status"].as_str() {
        Some("unavailable") => "unavailable",
        _ => match https["match"].as_str() {
            Some("expected") => "ok",
            Some("unexpected") => "unexpected_code",
            _ => https["failure"].as_str().unwrap_or("failed"),
        },
    }
}

impl Target {
    fn describe(&self) -> Value {
        let method = if self.request.max_bytes.is_some() {
            "GET"
        } else {
            "HEAD"
        };
        json!({"id":self.id,"host":self.host,"path":self.request.path,"method":method,"expect":self.request.expect})
    }

    fn run(&self, router: &Router) -> Value {
        let mut result = self.describe();
        let Some(ip) = observed::resolve(self.host) else {
            result["dns"] = json!({"address":null,"kind":null,"provenance":"unknown"});
            result["https"] = json!({"status":"not_checked"});
            result["quic"] = json!({"status":"not_checked"});
            result["verdict"] = "dns_failed".into();
            return result;
        };
        let kind = if routing::fakeip(&ip) { "FakeIP" } else { "IP" };
        result["dns"] = json!({"address":ip,"kind":kind,"provenance":"observed"});
        result["https"] = observed::request(router, self.host, &ip, false, &self.request);
        result["quic"] = observed::request(router, self.host, &ip, true, &self.request);
        result["verdict"] = verdict(&result["https"]).into();
        result
    }
}

impl Profile {
    fn describe(&self) -> Value {
        let targets: Vec<_> = self.targets.iter().map(Target::describe).collect();
        json!({"id":self.id,"label":self.label,"targets":targets})
    }

    fn run(&self, router: &Router) -> Value {
        let targets: Vec<_> = self.targets.iter().map(|t| t.run(router)).collect();
        // QUIC has a separate result. An absent HTTP/3 build of curl is
        // not evidence that an otherwise reachable service is broken.
        let severity = targets
            .iter()
            .map(|t| match t["verdict"].as_str() {
                Some("ok") => 0,
                Some("unavailable") => 1,
                Some("unexpected_code") => 2,
                _ => 3,
            })
            .max()
            .unwrap_or(0);
        let verdict = ["ok", "unavailable", "unexpected_code", "failed"][severity];
        json!({"profile":self.id,"label":self.label,"origin":"router","targets":targets,"verdict":verdict})
    }
}

pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let result = match arg(args, 0) {
        "list" => json!({"profiles":PROFILES.iter().map(Profile::describe).collect::<Vec<_>>()}),
        "run" => match PROFILES.iter().find(|p| p.id == arg(args, 1)) {
            Some(profile) => profile.run(router),
            None => json!({"error":"unknown_profile"}),
        },
        _ => {
            eprintln!("Usage: diagnostics/service_probe.uc list | run <profile>");
            return Ok(1);
        }
    };
    println!("{}", json_text(&result));
    Ok(u8::from(result.get("error").is_some()))
}
