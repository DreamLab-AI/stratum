//! The pod proxy alone, against a scripted controller (`proxy.sock`), a
//! scripted signer (`signer-app.sock`) and a scripted gate (TCP), each
//! recording what it received, with a manual clock.

mod limits;
mod requests;
mod secrets;
mod support;
mod view;
