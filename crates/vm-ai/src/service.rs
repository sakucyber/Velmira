use std::{collections::HashMap, time::Duration};

use crate::route::{Candidate, Failure, Limits, Policy, RouteError, Router, Strategy, Unavailable};
use crate::{ComicPage, Error, Provider, Storyboard};

pub struct Connection {
    pub endpoint: String,
    pub key: String,
    pub text_model: String,
    pub image_model: String,
    pub rpm: u32,
    pub concurrency: u16,
}

pub struct ComicService {
    connections: HashMap<String, Provider>,
    router: Router,
}

impl ComicService {
    pub fn new(connections: Vec<Connection>, strategy: Strategy) -> Result<Self, Error> {
        let mut providers = HashMap::with_capacity(connections.len());
        let mut candidates = Vec::new();
        for (index, connection) in connections.into_iter().enumerate() {
            let name = (index + 1).to_string();
            let provider = Provider::new(
                &connection.endpoint,
                connection.key,
                &connection.text_model,
                &connection.image_model,
            )?;
            let limits = Limits {
                rpm: connection.rpm,
                concurrency: connection.concurrency,
            };
            for model in [&provider.text_model, &provider.image_model] {
                if model.is_empty() {
                    continue;
                }
                let candidate = Candidate {
                    connection: name.clone(),
                    model: model.clone(),
                    limits,
                };
                if !candidates.contains(&candidate) {
                    candidates.push(candidate);
                }
            }
            providers.insert(name, provider);
        }
        let router = Router::new(
            candidates,
            Policy {
                strategy,
                timeout: Duration::from_secs(180),
                ..Policy::default()
            },
        )
        .map_err(|error| Error::Pool(error.to_string()))?;
        Ok(Self {
            connections: providers,
            router,
        })
    }

    pub fn storyboard(&self, source: &str) -> Result<Storyboard, Error> {
        self.router
            .run_filtered(
                |candidate| self.connections[&candidate.connection].text_model == candidate.model,
                |candidate, remaining| {
                    self.connections[&candidate.connection]
                        .storyboard(
                            source,
                            &candidate.model,
                            remaining.min(Duration::from_secs(60)),
                        )
                        .map_err(classify)
                },
            )
            .map_err(routing_error)
    }

    pub fn render(&self, board: &Storyboard) -> Result<ComicPage, Error> {
        self.render_layout(board, crate::manga::Layout::default())
    }

    pub fn render_layout(
        &self,
        board: &Storyboard,
        layout: crate::manga::Layout,
    ) -> Result<ComicPage, Error> {
        self.router
            .run_filtered(
                |candidate| self.connections[&candidate.connection].image_model == candidate.model,
                |candidate, remaining| {
                    self.connections[&candidate.connection]
                        .render_layout(board.clone(), &candidate.model, remaining, layout)
                        .map_err(classify)
                },
            )
            .map_err(routing_error)
    }
}

fn classify(error: Error) -> Failure<Error> {
    match error {
        Error::RateLimited(Some(delay)) => Failure::cooldown(error).with_retry_after(delay),
        Error::RateLimited(None) => Failure::cooldown(error),
        Error::Connect => Failure::retry(error),
        Error::Auth(_) | Error::Balance | Error::Status(404) => Failure::failover(error),
        // A timeout or failure after submission can still result in a charge.
        _ => Failure::abort(error),
    }
}

fn routing_error(error: RouteError<Error>) -> Error {
    match error {
        RouteError::Aborted { error, .. } | RouteError::Exhausted { last: error, .. } => error,
        RouteError::Unavailable {
            reason: Unavailable::Deadline,
        } => Error::Timeout,
        RouteError::Unavailable {
            reason: Unavailable::Cooldown,
        } => Error::RateLimited(None),
        RouteError::Unavailable {
            reason: Unavailable::Capacity,
        } => Error::Pool("连接达到请求频率或并发上限".into()),
        RouteError::Unavailable {
            reason: Unavailable::NoCandidate,
        } => Error::Pool("没有匹配的模型".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn rate_limited_text_connection_falls_back_and_does_not_receive_an_image_request() {
        let first = TcpListener::bind("127.0.0.1:0").unwrap();
        let second = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoints = [first.local_addr().unwrap(), second.local_addr().unwrap()];
        let first_worker = thread::spawn(move || {
            serve(
                &first,
                "/v1/chat/completions",
                "429 Too Many Requests",
                "{}",
                "Retry-After: 120\r\n",
            );
        });
        let second_worker = thread::spawn(move || {
            let storyboard = serde_json::json!({"panels":[
                {"visual":"A woman opens a red door","source_quote":"她推开门"},
                {"visual":"The snow falls outside","source_quote":"外面下雪"}
            ]});
            let response =
                serde_json::json!({"choices":[{"message":{"content":storyboard.to_string()}}]});
            serve(
                &second,
                "/v1/chat/completions",
                "200 OK",
                &response.to_string(),
                "",
            );
            let image = include_bytes!("../../vm-media/tests/fixtures/page.jpg");
            use base64::Engine as _;
            let body = serde_json::json!({"data":[{"b64_json":base64::engine::general_purpose::STANDARD.encode(image)}]});
            serve(
                &second,
                "/v1/images/generations",
                "200 OK",
                &body.to_string(),
                "",
            );
        });
        let service = ComicService::new(
            endpoints
                .into_iter()
                .enumerate()
                .map(|(index, endpoint)| Connection {
                    endpoint: format!("http://{endpoint}/v1"),
                    key: String::new(),
                    text_model: "text".into(),
                    image_model: if index == 0 {
                        String::new()
                    } else {
                        "image".into()
                    },
                    rpm: 20,
                    concurrency: 1,
                })
                .collect(),
            Strategy::Ordered,
        )
        .unwrap();
        let board = service.storyboard("她推开门，外面下雪。").unwrap();
        assert_eq!(board.panels.len(), 2);
        let page = service.render(&board).unwrap();
        assert_eq!(page.storyboard, board);
        first_worker.join().unwrap();
        second_worker.join().unwrap();
    }

    fn serve(listener: &TcpListener, route: &str, status: &str, body: &str, headers: &str) {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), format!("POST {route} HTTP/1.1"));
        let mut length = 0;
        loop {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap();
                }
            }
        }
        let mut input = vec![0; length];
        reader.read_exact(&mut input).unwrap();
        let _: serde_json::Value = serde_json::from_slice(&input).unwrap();
        write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n{headers}\r\n{body}", body.len()).unwrap();
    }
}
