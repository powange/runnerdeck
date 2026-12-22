use runnerdeck_core::agent::{Agent, Roots};
use runnerdeck_core::relay::{AgentReport, RelayClient};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(5);
/// Première mesure : la suivante, qui donne le CPU, vient sans attendre.
const FIRST: Duration = Duration::from_secs(1);

/// N'écrit un message que s'il change, pour ne pas remplir le journal toutes les 5 secondes.
#[derive(Default)]
struct Log(String);

impl Log {
    fn say(&mut self, text: String) {
        if self.0 != text {
            println!("{text}");
            self.0 = text;
        }
    }
}

pub async fn run(url: &str, key: String, machine: Option<String>) -> Result<(), String> {
    let client = RelayClient::new(url, key.into()).map_err(|e| e.to_string())?;
    let roots = Roots::default();
    let machine = machine
        .or_else(|| roots.hostname())
        .ok_or("nom de la machine inconnu : renseigne RUNNERDECK_MACHINE")?;
    let system = roots.system();
    println!(
        "Agent RunnerDeck {} sur {machine}, serveur {url}",
        env!("CARGO_PKG_VERSION")
    );
    let mut agent = Agent::new(roots);
    let (mut sent, mut seen) = (Log::default(), Log::default());
    loop {
        let measure = agent.measure().await.map_err(|e| e.to_string())?;
        let mut names: Vec<&str> = measure.runners.iter().map(|r| r.name.as_str()).collect();
        names.sort_unstable();
        let mut problems = measure.problems;
        problems.sort_unstable();
        let mut lines = vec![if names.is_empty() {
            "Aucun runner en marche trouvé sur cette machine".to_owned()
        } else {
            format!("Runners mesurés : {}", names.join(", "))
        }];
        lines.extend(problems.into_iter().map(|p| format!("Runner ignoré : {p}")));
        seen.say(lines.join("\n"));

        let first = measure.runners.iter().any(|r| r.cpu.is_none());
        let report = AgentReport {
            machine: machine.clone(),
            system,
            version: env!("CARGO_PKG_VERSION").into(),
            paused: false,
            runners: measure.runners,
        };
        sent.say(match client.push(&report).await {
            Ok(_) => "Mesures reçues par le serveur".to_owned(),
            Err(e) => format!("Envoi impossible, nouvel essai toutes les 5 secondes : {e}"),
        });
        tokio::time::sleep(if first { FIRST } else { EVERY }).await;
    }
}
