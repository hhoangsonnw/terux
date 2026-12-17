use crate::modules::stream_admission;

pub(super) use stream_admission::{AllowedOrigins, Incoming, StreamTokens};

use super::hub::Endpoint;
use super::wire::{MAX_REQUEST_LEN, StreamRequest, decode_request};

pub(super) type Admission = stream_admission::Admission<Endpoint, StreamRequest>;

pub(super) fn admit(
    origins: &AllowedOrigins,
    tokens: &StreamTokens,
    incoming: &Incoming<'_>,
) -> Admission {
    stream_admission::admit(
        origins,
        tokens,
        incoming,
        |path| match path {
            "/poll" => Some(Endpoint::Poll),
            "/ack" => Some(Endpoint::Ack),
            _ => None,
        },
        |body| {
            decode_request(body)
                .map(|request| (request.token, request))
                .map_err(|error| error.message())
        },
        MAX_REQUEST_LEN,
        "unknown terax-pty endpoint",
    )
}

#[cfg(test)]
#[path = "tests/gate.rs"]
mod tests;
