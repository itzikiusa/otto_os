#!/bin/bash
# Remove the Jenkins sandbox: its containers (controller, agent, git), its
# network and its volume — only the otto-jenkins-sandbox-* objects compose
# created, nothing else. --images also removes the images up.sh built or
# pulled (the pinned tags below, which nothing else uses).
set -euo pipefail
cd "$(dirname "$0")"
ENV_FILE=${OTTO_JENKINS_SANDBOX_ENV:-${TMPDIR:-/tmp}/otto-jenkins-sandbox.env}
docker compose -p otto-jenkins-sandbox -f docker-compose.yml --profile agent down -v --remove-orphans
if [ "${1:-}" = --images ]; then
  docker image rm otto-jenkins-sandbox-controller:2.580.3 jenkins/inbound-agent:3396.ve02b_5cde31b_2-5-jdk21 \
    jenkins/jenkins:2.580.3-lts-jdk21 2>/dev/null || true
fi
rm -f "$ENV_FILE"
echo "sandbox removed"
