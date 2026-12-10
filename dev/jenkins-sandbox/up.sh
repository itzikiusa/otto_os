#!/bin/bash
# Bring the Jenkins sandbox up (design jenkins-devops.md §5): build the pinned
# image, start controller + git server, mint an API token per user, start the
# inbound agent, index the multibranch job, and write everything a test needs
# into a throwaway env file. Idempotent: a running sandbox is reused.
#
#   heavy.sh dev/jenkins-sandbox/up.sh        # run it under the heavy-job lock
#   . "${OTTO_JENKINS_SANDBOX_ENV:-${TMPDIR:-/tmp}/otto-jenkins-sandbox.env}"
#
# Controller: http://127.0.0.1:18080 (loopback only). Users: admin,
# otto-reader (read), otto-builder (read, build, cancel, replay),
# otto-builder-noreplay (read, build, cancel).
set -euo pipefail
cd "$(dirname "$0")"
URL=http://127.0.0.1:18080
ENV_FILE=${OTTO_JENKINS_SANDBOX_ENV:-${TMPDIR:-/tmp}/otto-jenkins-sandbox.env}
compose() { docker compose -p otto-jenkins-sandbox -f docker-compose.yml "$@"; }
# -g: tree=jobs[name] brackets are Jenkins syntax, not curl globs.
curl() { command curl -g "$@"; }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }

if [ ! -s "$ENV_FILE" ]; then
  umask 077
  {
    echo "JENKINS_SANDBOX_URL=$URL"
    for v in ADMIN READER BUILDER NOREPLAY; do echo "OTTO_JS_${v}_PASSWORD=$(openssl rand -hex 16)"; done
    echo "OTTO_JS_DEMO_TOKEN=$(openssl rand -hex 12)"
  } > "$ENV_FILE"
fi
set -a; . "$ENV_FILE"; set +a

echo "building and starting the controller and the git server…"
compose build -q controller
compose up -d git controller

echo -n "waiting for $URL/login"
for _ in $(seq 1 180); do
  code=$(curl -s -o /dev/null -w '%{http_code}' "$URL/login" || true)
  [ "$code" = 200 ] && break
  echo -n .; sleep 2
done
echo
[ "$code" = 200 ] || { echo "controller did not come up (last HTTP $code); see: docker logs otto-jenkins-sandbox-controller" >&2; exit 1; }

# A token per user: POST generateNewToken with the user's password, which
# needs a crumb bound to the session cookie (token requests are crumb-exempt;
# password requests are not).
mint() {
  local user=$1 pass=$2 jar crumb
  jar=$(mktemp)
  crumb=$(curl -sf -c "$jar" -u "$user:$pass" "$URL/crumbIssuer/api/json" | json 'd["crumbRequestField"]+": "+d["crumb"]')
  curl -sf -b "$jar" -u "$user:$pass" -H "$crumb" --data-urlencode newTokenName=otto-sandbox \
    "$URL/user/$user/descriptorByName/jenkins.security.ApiTokenProperty/generateNewToken" | json 'd["data"]["tokenValue"]'
  rm -f "$jar"
}
token_ok() { [ -n "$2" ] && [ "$(curl -s -o /dev/null -w '%{http_code}' -u "$1:$2" "$URL/whoAmI/api/json")" = 200 ]; }
for pair in admin:ADMIN otto-reader:READER otto-builder:BUILDER otto-builder-noreplay:NOREPLAY; do
  user=${pair%%:*}; key=${pair##*:}
  pw_var=OTTO_JS_${key}_PASSWORD; tok_var=OTTO_JS_${key}_TOKEN
  if ! token_ok "$user" "${!tok_var:-}"; then
    tok=$(mint "$user" "${!pw_var}")
    grep -v "^$tok_var=" "$ENV_FILE" > "$ENV_FILE.tmp" || true
    echo "$tok_var=$tok" >> "$ENV_FILE.tmp"; mv "$ENV_FILE.tmp" "$ENV_FILE"
    printf -v "$tok_var" '%s' "$tok"
  fi
done
ADMIN="admin:$OTTO_JS_ADMIN_TOKEN"
# On a reused home the boot-time Job DSL run can lose items it adds in new
# folders; a reload applies the JCasC jobs again (idempotent).
curl -sf -u "$ADMIN" -X POST "$URL/configuration-as-code/reload" -o /dev/null

# The inbound agent: its secret comes from the node's JNLP file.
OTTO_JS_AGENT_SECRET=$(curl -sf -u "$ADMIN" "$URL/computer/agent-linux/jenkins-agent.jnlp" \
  | python3 -c "import sys,re; print(re.findall(r'<argument>([0-9a-f]{64})</argument>', sys.stdin.read())[0])")
export OTTO_JS_AGENT_SECRET
compose --profile agent up -d agent
echo -n "waiting for agent-linux to come online"
for _ in $(seq 1 60); do
  off=$(curl -sf -u "$ADMIN" "$URL/computer/agent-linux/api/json?tree=offline" | json 'd["offline"]' || echo True)
  [ "$off" = False ] && break
  echo -n .; sleep 2
done
echo
[ "$off" = False ] || { echo "agent did not connect; see: docker logs otto-jenkins-sandbox-agent" >&2; exit 1; }

# Index the multibranch project (Job DSL creates it unindexed).
curl -sf -u "$ADMIN" -X POST "$URL/job/team/job/svc/build?delay=0" -o /dev/null
for _ in $(seq 1 60); do
  n=$(curl -sf -u "$ADMIN" "$URL/job/team/job/svc/api/json?tree=jobs[name]" | json 'len(d["jobs"])' || echo 0)
  [ "$n" -ge 2 ] && break
  sleep 2
done
# A Pipeline learns its parameters on a run, and the reload above forgets them:
# build team/app once (the e2e specs build it with parameters, which Jenkins
# refuses until then).
if [ "$(curl -sf -u "$ADMIN" "$URL/job/team/job/app/api/json?tree=property%5BparameterDefinitions%5Bname%5D%5D" | json 'sum(len(p.get("parameterDefinitions") or []) for p in d["property"])' || echo 1)" = 0 ]; then
  curl -sf -u "$ADMIN" -X POST "$URL/job/team/job/app/build?delay=0" -o /dev/null
  for _ in $(seq 1 60); do
    curl -sf -u "$ADMIN" "$URL/job/team/job/app/lastBuild/api/json?tree=building" | json 'd["building"]' | grep -q False && break
    sleep 2
  done
fi
# History fixtures: 45 builds of acme/shop-build on a few branches, queued once.
b=$(curl -sf -u "$ADMIN" "$URL/job/acme/job/shop-build/api/json?tree=nextBuildNumber" | json 'd["nextBuildNumber"]' || echo 99)
if [ "$b" -le 1 ]; then
  for i in $(seq 1 45); do
    br=$(echo main release/2.0 feature/cart hotfix/2.0.1 | cut -d' ' -f$((i % 4 + 1)))
    curl -sf -u "$ADMIN" -X POST "$URL/job/acme/job/shop-build/buildWithParameters" --data-urlencode "gitBranch=$br" --data-urlencode "NOTE=seed $i" -o /dev/null
  done
fi
echo "sandbox up: $URL (branches indexed in team/svc: $n)"
echo "env file: $ENV_FILE"
