//! Capture two synthetic responses for the same prompt, without a provider.
use blood_anything::shadow_replay::Capture;
use std::{io::Write, sync::mpsc::sync_channel};

fn main() -> anyhow::Result<()> {
    let (queue, samples) = sync_channel(2);
    for answer in ["  Good morning!", "Hi!"] {
        let input = " Hello ";
        let mut capture = Capture::new(input.into());
        let prompt = input.trim();
        capture.check("normalize", prompt);
        let reply = capture.call("model", prompt, || answer.to_owned());
        capture.submit(reply.trim().into(), &queue)?;
    }
    drop(queue);
    let mut out = std::io::stdout().lock();
    for sample in samples {
        out.write_all(&sample)?;
    }
    Ok(())
}
