//! Capability interfaces are available even in a build without the backing services.
use crate::bridge::contract::{
    AnswerRef, CaseRef, Descriptor, FieldRef, Interface, MethodRef, Mode, Need, ShapeRef,
    TypeRef::{self, Any, Bool, Float, Int, List, Named, Nothing, Optional, Str},
};
use std::sync::LazyLock;

const RESPONSE: TypeRef = Named {
    name: "HttpResponse",
    args: &[],
    key: false,
    shape: || {
        &ShapeRef::Record(&[
            FieldRef {
                name: "status",
                ty: Int { min: 100, max: 999 },
            },
            FieldRef {
                name: "ok",
                ty: Bool,
            },
            FieldRef {
                name: "body",
                ty: Str,
            },
            FieldRef {
                name: "json",
                ty: Any,
            },
        ])
    },
};

macro_rules! failures {
    ($name:literal, $($kind:literal $(=> $fields:expr)?),*) => {
        Named {
            name:$name, args:&[], key:false,
            shape:|| &ShapeRef::Error(&[$(CaseRef{name:$kind,fields:failures!(@fields $($fields)?)}),*]),
        }
    };
    (@fields) => { &[] };
    (@fields $fields:expr) => { $fields };
}

const HTTP_ERROR: TypeRef = failures!("HttpError",
    "unknown_host", "client_unavailable", "timeout", "connect", "decode", "bad_request", "transport",
    "http_status" => &[
        FieldRef{name:"status",ty:Int{min:100,max:999}},
        FieldRef{name:"body",ty:Str},
        FieldRef{name:"json",ty:Any},
    ]
);
const STORAGE_ERROR: TypeRef = failures!("StorageError", "storage");
const SYSTEM_ERROR: TypeRef = failures!("SystemError", "denied", "unsupported", "failed");

macro_rules! capability {
    ($name:literal, $needs:expr, $($method:literal ($($param:literal : $ty:expr),*) => $answer:expr, $err:expr, $mode:expr, $doc:literal);* $(;)?) => {
        Descriptor{name:$name,version:1,needs:$needs,methods:&[$(MethodRef{
            name:$method,params:&[$(FieldRef{name:$param,ty:$ty}),*],secret:&[],
            answer:AnswerRef::Once($answer),mode:$mode,doc:$doc,err:$err,
        }),*]}
    };
}

static BUILTINS: &[Descriptor] = &[
    capability!("Http",&[Need::Network],
        "get"("url":Str) => RESPONSE, Some(HTTP_ERROR), None, "Fetch a URL.";
        "post"("url":Str,"body":Optional(&Any)) => RESPONSE, Some(HTTP_ERROR), None, "Post text or JSON.";
        "request"("options":Any) => RESPONSE, Some(HTTP_ERROR), None, "Send an HTTP request with options.";
    ),
    capability!("Json",&[],
        "parse"("text":Str) => Any, Some(failures!("ParseError","invalid_json")), Some(Mode::Read), "Read a JSON value.";
        "stringify"("value":Any) => Str, None, Some(Mode::Read), "Write a JSON value as text.";
    ),
    capability!("Store",&[Need::Files],
        "get"("key":Str,"fallback":Optional(&Any)) => Any, Some(STORAGE_ERROR), Some(Mode::Read), "Read a saved value or its fallback.";
        "set"("key":Str,"value":Any) => Nothing, Some(STORAGE_ERROR), Some(Mode::Complete), "Save a value.";
        "remove"("key":Str) => Nothing, Some(STORAGE_ERROR), Some(Mode::Complete), "Remove a saved value.";
        "keys"() => List(&Str), Some(STORAGE_ERROR), Some(Mode::Read), "List saved keys.";
    ),
    capability!("System",&[Need::Files,Need::Processes],
        "openUrl"("url":Str) => Nothing, Some(failures!("OpenError","scheme_not_allowed","failed")), None, "Open a URL.";
        "reveal"("path":Str) => Nothing, Some(failures!("RevealError","failed")), None, "Reveal a file.";
        "openFile"("options":Optional(&Any)) => List(&Str), Some(SYSTEM_ERROR), None, "Choose files to open.";
        "saveFile"("options":Optional(&Any)) => Optional(&Str), Some(SYSTEM_ERROR), None, "Choose a destination.";
        "pickFolder"("options":Optional(&Any)) => Optional(&Str), Some(SYSTEM_ERROR), None, "Choose a folder.";
        "notify"("notification":Any) => Nothing, Some(SYSTEM_ERROR), None, "Show a notification.";
        "badge"("text":Optional(&Str)) => Nothing, Some(SYSTEM_ERROR), None, "Set or clear the badge.";
        "progress"("fraction":Optional(&Float)) => Nothing, Some(SYSTEM_ERROR), None, "Set or clear progress.";
    ),
];

pub(super) fn descriptor(name: &str) -> Option<&'static Descriptor> {
    BUILTINS.iter().find(|d| d.name == name)
}

/// The interfaces available without a controller file.
#[must_use]
pub fn interfaces() -> &'static [Interface] {
    static TABLE: LazyLock<Vec<Interface>> = LazyLock::new(|| {
        BUILTINS
            .iter()
            .filter_map(|d| Interface::of(d).ok())
            .collect()
    });
    &TABLE
}
