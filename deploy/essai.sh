#!/usr/bin/env bash
# Essai réel des deux stacks (lancé par la CI) : de faux runners, l'un en service systemd avec un
# conteneur de job, l'autre lancé à la main. Demande Docker, systemd et sudo.
set -euo pipefail
cd "$(dirname "$0")"
export RUNNERDECK_CLE=cle-d-essai-0123456789 RUNNERDECK_MACHINE=essai
export RUNNERDECK_SERVEUR=http://172.17.0.1:8787
url=http://127.0.0.1:8787
work=$(mktemp -d)
svc=actions.runner.powange-app.essai-1.service

finish() {
  code=$?
  [ $code = 0 ] || for s in serveur agent; do docker compose -f $s/compose.yaml logs || true; done
  docker rm -f essai-job >/dev/null 2>&1 || true
  for s in agent serveur; do docker compose -f $s/compose.yaml down >/dev/null 2>&1 || true; done
  sudo systemctl stop "$svc" 2>/dev/null || true
  kill "${manual:-}" 2>/dev/null || true
  exit $code
}
trap finish EXIT

# Le nom du processus vient du fichier exécuté : des copies de `bash` suffisent.
runner() {
  mkdir -p "$work/$1/bin"
  cp /bin/bash "$work/$1/bin/Runner.Listener"
  cp /bin/bash "$work/$1/bin/Runner.Worker"
  printf '\xEF\xBB\xBF{"agentName": "%s", "gitHubUrl": "https://github.com/powange/app"}' "$1" > "$work/$1/.runner"
}
runner essai-1
runner essai-2
chmod 700 "$work" # comme un dossier personnel : l'agent doit quand même le lire
sudo systemd-run --unit="$svc" "$work/essai-1/bin/Runner.Listener" -c \
  "'$work/essai-1/bin/Runner.Worker' -c 'while :; do :; done'; true"
"$work/essai-2/bin/Runner.Listener" -c 'while :; do sleep 1; done' &
manual=$!
docker run -d --name essai-job -v "$work/essai-1:/w" alpine:3 sleep 600 >/dev/null

docker compose -f serveur/compose.yaml up -d --pull never
docker compose -f agent/compose.yaml up -d --pull never

[ "$(curl -s -o /dev/null -w '%{http_code}' $url/api/v1/mesures)" = 401 ]
for _ in $(seq 30); do
  sleep 2
  state=$(curl -fsS -H "Authorization: Bearer $RUNNERDECK_CLE" $url/api/v1/mesures || true)
  if jq -e '.machines[0] | .machine == "essai" and .system == "linux" and
      (.runners | length == 2) and
      (.runners[] | select(.name == "essai-1") | .cpu > 10 and .memory > 0 and .containers == 1) and
      (.runners[] | select(.name == "essai-2") | .cpu != null and .cpu < 5 and .memory > 0)' \
      <<<"$state" >/dev/null 2>&1; then
    jq . <<<"$state"
    docker compose -f serveur/compose.yaml exec -T serveur runnerdeck-server sante
    echo "Essai réussi"
    exit 0
  fi
done
echo "Résultat inattendu : $state" >&2
exit 1
