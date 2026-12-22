# RunnerDeck

Gestionnaire de runners GitHub Actions auto-hébergés pour Windows : ajouter, supprimer, démarrer et
arrêter des runners, sans ligne de commande.

**État : v0.3, runners Linux dans WSL2 et runners Windows natifs.**

## Ce que fait l'appli

- Connexion par jeton fine-grained, rangé dans le Gestionnaire d'identification Windows.
- Tableau des runners : nom, type, dépôt, étiquettes, état (occupé, libre, hors ligne, arrêté),
  actualisé automatiquement. Les runners des mêmes dépôts installés ailleurs apparaissent en « Distant ».
  Un logo indique le système de chaque runner. GitHub ne distingue pas WSL d'un Linux ordinaire :
  un runner distant sous WSL s'affiche « Linux », sauf si l'agent de mesure y est installé (voir plus bas).
- Assistant d'ajout de runners Linux WSL : dépôt ou organisation, vérification des prérequis,
  nombre, noms, étiquettes. L'appli télécharge `actions/runner`, vérifie son SHA-256, lance
  `config.sh --unattended` et installe le service systemd.
- Assistant d'ajout de runners Windows natifs (v0.2) : service Windows sous le compte local
  `gh-runner`, sans droits administrateur. Voir plus bas.
- Dupliquer un runner (menu de la ligne) : l'appli installe un ou plusieurs runners supplémentaires
  du même type, pour le même dépôt et avec les mêmes étiquettes. Seuls les noms changent.
- Suppression propre : service, désenregistrement GitHub (`config.sh remove`, ou l'API en repli), fichiers.
- Démarrer et arrêter un runner, ou tous.
- Journal systemd de chaque runner.
- Sous chaque runner occupé, une deuxième ligne donne le job en cours (workflow, job, branche) et
  depuis combien de temps il tourne, avec un lien vers GitHub.
  Pour un runner d'organisation, l'appli cherche le job dans les 15 dépôts poussés le plus récemment.
- CPU et mémoire de chaque runner de ce PC, en part du PC entier (100 % de CPU = tous les cœurs),
  mesurés toutes les 5 secondes environ quand la fenêtre est ouverte. Voir plus bas.
- CPU et mémoire des runners des autres machines, grâce à un serveur de mesures à installer avec
  Docker, relié à chaque RunnerDeck (ou à un agent sur les machines Linux sans l'appli) : voir [deploy/README.md](deploy/README.md).
- Icône dans la barre des tâches : infobulle « N occupés / M libres », menu rapide, pastille
  orange quand un runner de ce PC exécute un job.
  Fermer la fenêtre la cache ; les runners tournent de toute façon comme services.
- Démarrage avec Windows (réglage, activé par défaut) : fenêtre cachée, sans UAC.
- Une seule actualisation, faite en tâche de fond : la page affiche le résultat sans interroger
  WSL elle-même. Chaque appel à `wsl.exe` est limité dans le temps (90 s, 20 min pour les
  installations) : un WSL bloqué ne fige plus l'appli.
- Alerte 7 jours avant l'expiration du jeton GitHub (tableau, réglages, infobulle).
- Libérer de l'espace (réglages) : conteneurs arrêtés, images Docker inutilisées et cache de build
  de plus de 7 jours, anciens journaux des runners ; en option, dossiers de travail des runners
  libres. Le nettoyage peut aussi tourner chaque semaine (sans arrêter les runners).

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
    `docker info` à chaque actualisation : si Docker Desktop ne répond pas trois fois de suite, il met les runners libres
    en pause pour qu'ils ne prennent pas de jobs voués à l'échec (un runner occupé finit d'abord son job), et les relance quand Docker revient.
- Un jeton fine-grained sur tes dépôts avec **Administration : lecture et écriture** et
  **Actions : lecture** (la page Réglages a un lien qui ouvre le formulaire GitHub déjà rempli).

L'assistant crée l'utilisateur Linux `runner` et l'ajoute au groupe `docker` si besoin
(bouton « Préparer la distribution »).

## Runners Windows natifs

- Dossiers : `C:\actions-runners\<dépôt>-<nom>` (chemin court pour les builds).
- Compte de service : `gh-runner`, local, sans droits administrateur, masqué de l'écran de
  connexion et privé d'ouverture de session interactive. Son mot de passe est généré par l'appli et
  rangé dans le Gestionnaire d'identification (`runnerdeck` / `service-account`), jamais affiché.
- L'enregistrement auprès de GitHub (`Runner.Listener configure`) se fait sans élévation, le jeton
  passant par une variable d'environnement.
- Une seule demande UAC par ajout ou suppression : l'appli se relance elle-même en auxiliaire
  administrateur pour créer le compte, créer ou supprimer les services, et autoriser ton compte à
  démarrer et arrêter ces services sans UAC.
- Outils pour les jobs, installables depuis l'assistant (une demande UAC) :
  - Node.js LTS pour toute la machine (winget) ;
  - Rust (rustup, profil minimal) dans `C:\actions-runners\_outils`, accessible à `gh-runner` ;
  - outils de compilation C++ de Visual Studio 2022 (winget), nécessaires à Rust sous Windows.

  Les services ne voient les variables d'environnement de la machine qu'après un redémarrage de
  Windows ; l'appli écrit donc `PATH` dans le fichier `.path` de chaque runner et `RUSTUP_HOME`,
  `CARGO_HOME` dans son `.env`, puis redémarre les runners Windows.

## CPU et mémoire

- Runners WSL : compteurs du service systemd, plus `docker stats` pour les conteneurs du job. Un
  conteneur est rattaché au runner par l'étiquette que `actions/runner` lui pose (conteneur du job,
  services, actions Docker), par le dossier du projet Docker Compose, ou par un montage du dossier
  du runner.
- Runners Windows : tous les processus lancés par le service, sans élévation.
- Non compté : `docker build` (il tourne dans le moteur Docker, commun à tous les runners), un
  conteneur lancé par une étape sans aucun de ces liens, et les conteneurs lancés par un runner
  Windows.
- Runners des autres machines : GitHub ne donne pas ces chiffres. Le RunnerDeck ou l'agent de chaque
  machine les envoie à un serveur que l'appli lit. Fenêtre fermée, l'appli ne mesure que si une
  autre machine regarde ([deploy/README.md](deploy/README.md)).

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
| Clé du serveur de mesures | Gestionnaire d'identification, `runnerdeck` / `server-key` |
| Runners WSL | `/opt/actions-runners/<nom>`, utilisateur `runner` |
| Runners Windows | `C:\actions-runners\<dépôt>-<nom>`, compte `gh-runner` |
| Mot de passe de `gh-runner` | Gestionnaire d'identification, `runnerdeck` / `service-account` |

## Développement

```powershell
pnpm install
pnpm tauri dev        # appli en mode développement
pnpm tauri build      # installateur NSIS dans target\release\bundle\nsis
cargo test -p runnerdeck-core
```

- `crates/runnerdeck-core` : logique sans Tauri (API GitHub, paquets, WSL, inventaire, masquage), testable sous Linux.
- `crates/runnerdeck-server` : serveur de mesures et agent, publiés dans l'image
  `ghcr.io/powange/runnerdeck-server` à chaque release.
- `src-tauri` : commandes Tauri, icône de barre des tâches, maintien de WSL.
- `app` : interface Nuxt 4 + Nuxt UI 4 en mode SPA.

La CI construit l'installateur Windows à chaque push sur `main` (artefact « RunnerDeck-installateur »).

## Mises à jour automatiques

L'appli vérifie au démarrage puis toutes les heures s'il existe une version plus récente
(`latest.json` de la dernière release GitHub). Avec « Installer automatiquement » (réglages, activé
par défaut), elle télécharge la mise à jour, attend qu'aucun runner créé par l'appli n'exécute de
job, puis l'installe et redémarre. Sinon, ou pour ne pas attendre, le bandeau propose
« Installer et redémarrer ». Si des runners de ce PC exécutent un job à ce moment-là, une pop-up
propose d'attendre qu'ils soient libres ou d'installer de suite.
La mise à jour est signée : l'appli refuse tout paquet qui n'est pas signé par la clé du projet.
Les runners ne sont pas interrompus, ce sont des services indépendants de l'appli.

Conditions :

- le dépôt doit être **public**, sinon l'appli ne peut pas lire les releases ;
- les secrets `TAURI_SIGNING_PRIVATE_KEY` et `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` doivent être définis.

Publier une version : monter `version` dans `Cargo.toml` (workspace) et `package.json`, puis
pousser sur `main`. Si la release de cette version n'existe pas encore, le workflow « Release »
construit l'installateur signé, crée le tag et publie la release avec `latest.json`.

## Suite prévue

- v0.4 : aperçu au clic sur l'icône, notification d'échec, mise à jour de `actions/runner`.
- v1.0 : mode jeu, limites de ressources WSL.
