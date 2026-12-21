# RunnerDeck

Gestionnaire de runners GitHub Actions auto-hébergés pour Windows : ajouter, supprimer, démarrer et
arrêter des runners, sans ligne de commande.

**État : v0.1, runners Linux dans WSL2.** Le runner Windows natif arrive en v0.2.

## Ce que fait la v0.1

- Connexion par jeton fine-grained, rangé dans le Gestionnaire d'identification Windows.
- Tableau des runners : nom, type, dépôt, étiquettes, état (occupé, libre, hors ligne, arrêté),
  actualisé automatiquement. Les runners des mêmes dépôts installés ailleurs apparaissent en « Distant ».
- Assistant d'ajout de runners Linux WSL : dépôt ou organisation, vérification des prérequis,
  nombre, noms, étiquettes. L'appli télécharge `actions/runner`, vérifie son SHA-256, lance
  `config.sh --unattended` et installe le service systemd.
- Suppression propre : service, désenregistrement GitHub (`config.sh remove`, ou l'API en repli), fichiers.
- Démarrer et arrêter un runner, ou tous.
- Journal systemd de chaque runner.
- Icône dans la barre des tâches : infobulle « N occupés / M libres », menu rapide.
  Fermer la fenêtre la cache ; les runners tournent de toute façon comme services.

## Prérequis

- Windows 11 avec WSL2 et une distribution Ubuntu.
- systemd activé dans la distribution : dans `/etc/wsl.conf`
  ```ini
  [boot]
  systemd=true
  ```
  puis `wsl --shutdown`.
- Docker, au choix dans les réglages :
  - **Docker Engine** dans la distribution (l'assistant peut l'installer ou le démarrer) ;
  - **Docker Desktop** avec l'intégration WSL de la distribution. RunnerDeck vérifie alors
    `docker info` à chaque actualisation : si Docker Desktop ne répond pas, il met les runners
    en pause pour qu'ils ne prennent pas de jobs voués à l'échec, et les relance quand Docker revient.
- Un jeton fine-grained sur tes dépôts avec **Administration : lecture et écriture** et
  **Actions : lecture**.

L'assistant crée l'utilisateur Linux `runner` et l'ajoute au groupe `docker` si besoin
(bouton « Préparer la distribution »).

## Sécurité

- Aucun jeton n'est affiché, écrit sur le disque en clair ou passé en ligne de commande :
  le jeton d'enregistrement est transmis à `config.sh` par l'entrée standard
  (`ACTIONS_RUNNER_INPUT_TOKEN`).
- Les journaux de l'appli passent par un filtre qui masque tout ce qui ressemble à un jeton.
- L'archive du runner ne vient que de `github.com/actions/runner/releases` et son SHA-256 est
  comparé à la valeur publiée avant installation.
- La webview ne charge aucune ressource distante.

## Fichiers

| Donnée | Emplacement |
| --- | --- |
| Réglages et inventaire | `%APPDATA%\fr.powange.runnerdeck\config.toml` |
| Jeton GitHub | Gestionnaire d'identification, `runnerdeck` / `github-token` |
| Cache des archives | `%LOCALAPPDATA%\fr.powange.runnerdeck\cache` |
| Journal de l'appli | `%LOCALAPPDATA%\fr.powange.runnerdeck\logs` |
| Runners WSL | `/opt/actions-runners/<nom>`, utilisateur `runner` |

## Développement

```powershell
pnpm install
pnpm tauri dev        # appli en mode développement
pnpm tauri build      # installateur NSIS dans target\release\bundle\nsis
cargo test -p runnerdeck-core
```

- `crates/runnerdeck-core` : logique sans Tauri (API GitHub, paquets, WSL, inventaire, masquage), testable sous Linux.
- `src-tauri` : commandes Tauri, icône de barre des tâches, maintien de WSL.
- `app` : interface Nuxt 4 + Nuxt UI 4 en mode SPA.

La CI construit l'installateur Windows à chaque push sur `main` (artefact « RunnerDeck-installateur »).

## Mises à jour automatiques

L'appli vérifie au démarrage puis toutes les 6 heures s'il existe une version plus récente
(`latest.json` de la dernière release GitHub). Si oui, un bandeau propose « Installer et redémarrer ».
La mise à jour est signée : l'appli refuse tout paquet qui n'est pas signé par la clé du projet.
Les runners ne sont pas interrompus, ce sont des services indépendants de l'appli.

Conditions :

- le dépôt doit être **public**, sinon l'appli ne peut pas lire les releases ;
- les secrets `TAURI_SIGNING_PRIVATE_KEY` et `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` doivent être définis.

Publier une version : monter `version` dans `Cargo.toml` (workspace) et `package.json`, puis
pousser sur `main`. Si la release de cette version n'existe pas encore, le workflow « Release »
construit l'installateur signé, crée le tag et publie la release avec `latest.json`.

## Suite prévue

- v0.2 : runner Windows natif sous compte `gh-runner` sans droits admin, auxiliaire UAC.
- v0.3 : job en cours (workflow, job, durée), aperçu au clic sur l'icône, notification d'échec.
- v0.4 : démarrage avec Windows, mise à jour de `actions/runner`.
- v1.0 : mode jeu, limites de ressources WSL.
