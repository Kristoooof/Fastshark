//! Calls between two browsers (WebRTC). What both sides agree on is the
//! business of scripts (`script/rtc.js`); here are the ways, the encryption, and
//! what goes through.

mod line;
pub mod peer;
pub mod picture;
pub mod sound;
pub mod stun;
pub mod turn;
pub mod ways;
