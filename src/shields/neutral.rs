//! Compatibility resources are compiled into the app. Only filters that
//! actually block may select one. No remote destinations or script bodies.
use adblock::{
    Engine,
    resources::{MimeType, Resource, ResourceType},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};

#[derive(Debug, PartialEq)]
pub(super) struct Content {
    names: &'static [&'static str],
    pub mime: &'static str,
    pub body: &'static [u8],
}

const LOCAL: &[Content] = &[
    Content {
        names: &["noop.js", "noopjs", "abp-resource:blank-js"],
        mime: "application/javascript",
        body: b"",
    },
    Content {
        names: &["noop.css"],
        mime: "text/css",
        body: b"",
    },
    Content {
        names: &["noop.html", "noopframe"],
        mime: "text/html",
        body: b"",
    },
    Content {
        names: &["noop.txt", "nooptext"],
        mime: "text/plain",
        body: b"",
    },
    Content {
        names: &["noop.json", "noopjson"],
        mime: "application/json",
        body: b"{}",
    },
    Content {
        names: &["1x1.gif", "1x1-transparent.gif"],
        mime: "image/gif",
        body: b"GIF89a\x01\x00\x01\x00\x80\0\0\0\0\0\xff\xff\xff!\xf9\x04\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;",
    },
];

pub(super) fn install(engine: &mut Engine) {
    engine.use_resources(LOCAL.iter().map(|entry| Resource {
        name: entry.names[0].into(),
        aliases: entry.names.iter().skip(1).map(|s| s.to_string()).collect(),
        kind: ResourceType::Mime(MimeType::from_extension(entry.names[0])),
        content: STANDARD.encode(entry.body),
        dependencies: Vec::new(),
        permission: Default::default(),
    }));
}

pub(super) fn lookup(data: &str) -> Option<&'static Content> {
    let (mime, encoded) = data.strip_prefix("data:")?.split_once(";base64,")?;
    LOCAL
        .iter()
        .find(|entry| entry.mime == mime && STANDARD.encode(entry.body) == encoded)
}
