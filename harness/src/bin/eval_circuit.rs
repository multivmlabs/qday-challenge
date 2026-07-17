use hardware_challenge_harness::artifact::Artifact;
use hardware_challenge_harness::evaluator::{evaluate_artifact, write_result, EvaluationOptions};
use hardware_challenge_harness::{Track, OFFICIAL_SHOTS};
use std::path::PathBuf;

fn main() {
    if let Err(error) = run() {
        eprintln!("evaluation rejected: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut track = None;
    let mut artifact_path = PathBuf::from("artifact.bin");
    let mut output_path = PathBuf::from("score.json");
    let mut shots = OFFICIAL_SHOTS;
    let mut replay_seed = None;
    let mut allow_reduced = false;
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--track" => {
                index += 1;
                track = Some(
                    arguments
                        .get(index)
                        .ok_or("--track needs a value")?
                        .parse()?,
                );
            }
            "--artifact" => {
                index += 1;
                artifact_path = arguments
                    .get(index)
                    .ok_or("--artifact needs a value")?
                    .into();
            }
            "--output" => {
                index += 1;
                output_path = arguments.get(index).ok_or("--output needs a value")?.into();
            }
            "--shots" => {
                index += 1;
                shots = arguments
                    .get(index)
                    .ok_or("--shots needs a value")?
                    .parse()?;
            }
            "--sample-seed" => {
                index += 1;
                let bytes =
                    hex::decode(arguments.get(index).ok_or("--sample-seed needs a value")?)?;
                replay_seed = Some(
                    bytes
                        .try_into()
                        .map_err(|_| "sample seed must contain 32 bytes")?,
                );
            }
            "--allow-reduced" => allow_reduced = true,
            "--help" | "-h" => {
                println!("eval --track <neutral-atom|trapped-ion|superconducting> [--artifact artifact.bin] [--output score.json] [--sample-seed HEX] [--shots N --allow-reduced]");
                return Ok(());
            }
            other => return Err(format!("unknown argument '{other}'").into()),
        }
        index += 1;
    }
    let track: Track = track.ok_or("--track is required")?;
    if shots != OFFICIAL_SHOTS && !allow_reduced {
        return Err(
            "reduced shot counts require --allow-reduced and are never authoritative".into(),
        );
    }
    let artifact = Artifact::read_from_path(&artifact_path)?;
    let outcome = evaluate_artifact(
        &artifact,
        &EvaluationOptions {
            track,
            shots,
            replay_seed,
        },
    )?;
    write_result(&output_path, &outcome.record)?;
    println!(
        "{}: score {:.6}, failures {}/{}, result {}",
        track,
        outcome.record.score,
        outcome.record.failed_shots,
        outcome.record.shots,
        if outcome.accepted {
            "ACCEPTED"
        } else {
            "REJECTED"
        },
    );
    println!("wrote {}", output_path.display());
    if !outcome.accepted {
        std::process::exit(1);
    }
    Ok(())
}
