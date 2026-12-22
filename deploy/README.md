# CPU et mémoire des runners des autres machines

- Un **serveur**, une seule fois, sur une machine toujours allumée : il garde la dernière mesure de
  chaque machine, en mémoire.
- **RunnerDeck** sur chaque PC Windows : relié au serveur, il lit les chiffres des autres machines et
  envoie les siens (runners WSL et Windows), même fenêtre fermée. Pas besoin d'agent.
- Un **agent** sur chaque machine Linux sans RunnerDeck : il les trouve seul et envoie leurs
  chiffres toutes les 5 secondes. Aucun port n'est à ouvrir sur ces machines.

Le serveur et l'agent utilisent la même image, pour processeurs Intel et AMD (x86-64).

## 1. Le serveur

Dans Portainer : **Stacks**, **Add stack**, **Repository**.

| Champ | Valeur |
| --- | --- |
| Repository URL | `https://github.com/powange/runnerdeck` |
| Repository reference | `refs/heads/main` |
| Compose path | `deploy/serveur/compose.yaml` |
| Variable `RUNNERDECK_CLE` | une clé d'au moins 16 caractères, par exemple `openssl rand -hex 24` |
| Variable `RUNNERDECK_PORT` | facultatif, `8787` par défaut |

## 2. L'agent, sur chaque machine Linux sans RunnerDeck

Même chose avec `deploy/agent/compose.yaml` et ces variables :

| Variable | Valeur |
| --- | --- |
| `RUNNERDECK_SERVEUR` | adresse du serveur, par exemple `http://192.168.1.20:8787` |
| `RUNNERDECK_CLE` | la même clé |
| `RUNNERDECK_MACHINE` | facultatif, nom affiché |

Sans Portainer :

```bash
curl -fsSLO https://raw.githubusercontent.com/powange/runnerdeck/main/deploy/agent/compose.yaml
printf 'RUNNERDECK_SERVEUR=http://192.168.1.20:8787\nRUNNERDECK_CLE=la-cle\n' > .env
docker compose up -d
```

Son journal (`docker logs`) donne la liste des runners mesurés, ou la raison d'un échec.

## 3. L'appli, sur chaque PC

**Réglages**, **Runners des autres machines** : saisir l'adresse et la clé, **Tester**, puis
**Enregistrer**. Les chiffres apparaissent sur les runners « Distant », en part de leur machine.

## À savoir

- La clé et les mesures circulent en HTTP : à garder sur un réseau local. Depuis l'extérieur, passer
  par un VPN ou un proxy HTTPS.
- L'agent lit les fichiers de la machine (lecture seule) et utilise le socket Docker, ce qui
  équivaut à tous les droits sur cette machine. Il n'écoute sur aucun port et n'accepte aucune
  commande. Le serveur, lui, n'a aucun de ces accès.
- Sont reconnus les runners installés avec `svc.sh` ou lancés avec `run.sh`. Un runner qui tourne
  lui-même dans un conteneur est signalé dans le journal de l'agent, sans être mesuré.
- Mettre à jour : redéployer la stack (dans Portainer, **Pull and redeploy**).
