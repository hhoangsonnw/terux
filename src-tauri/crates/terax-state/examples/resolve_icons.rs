use std::io::Read;

use serde::{Deserialize, Serialize};
use terax_state::explorer::{resolve_file_icon, resolve_folder_icon};

#[derive(Deserialize)]
struct ProbeInput {
    files: Vec<String>,
    folders: Vec<String>,
}

#[derive(Serialize)]
struct ProbeOutput<'a> {
    files: Vec<&'a str>,
    folders: Vec<(&'a str, &'a str)>,
}

fn main() {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .expect("read stdin JSON");
    let input: ProbeInput = serde_json::from_str(&raw).expect("parse ProbeInput JSON");
    let files = input
        .files
        .iter()
        .map(|name| resolve_file_icon(name))
        .collect();
    let folders = input
        .folders
        .iter()
        .map(|name| resolve_folder_icon(name))
        .collect();
    let out = ProbeOutput { files, folders };
    serde_json::to_writer(std::io::stdout(), &out).expect("write ProbeOutput JSON");
}
