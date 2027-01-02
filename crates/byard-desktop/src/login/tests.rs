//! `Login` with the PAM of this computer, which a build machine may not have.

use std::path::Path;

use byard_core::bridge::Described as _;

use super::pam::tests::by;
use super::*;
use crate::testing::{call, kind, text};

#[test]
fn the_password_is_a_secret() {
    let check = Login::DESCRIPTOR.methods.iter().find(|m| m.name == "check");
    assert!(check.unwrap().is_secret(0));
}

#[tokio::test]
async fn a_password_with_a_zero_in_it_is_wrong() {
    let error = call(&Login, "check", vec![text("a\0b")]).await.unwrap_err();
    assert_eq!(kind(&error), "denied");
}

#[test]
fn rules_that_let_nobody_in_refuse_every_password() {
    // `other` denies what has no rules of its own.
    if !Path::new("/etc/pam.d/other").exists() {
        return;
    }
    match by(c"byard-has-no-such-rules", "hunter2") {
        // The last is when PAM is not here, only its rules.
        Err(
            ServiceError::Denied { .. }
            | ServiceError::Refused { .. }
            | ServiceError::Unavailable { .. },
        ) => {}
        other => panic!("{other:?}"),
    }
}
