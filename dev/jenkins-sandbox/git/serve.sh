#!/bin/bash
# Fixture git server of the Jenkins sandbox: turns each ./repos/<name> into a
# bare repo with history (svc also gets branch feature-x) and serves them over
# git:// with push enabled (so a test can add a branch and rescan).
set -euo pipefail
root=/srv/git
rm -rf "$root"; mkdir -p "$root"
git config --global user.email sandbox@otto.invalid
git config --global user.name "Otto sandbox"
git config --global init.defaultBranch main
for src in /fixtures/repos/*/; do
  name=$(basename "$src")
  work=$(mktemp -d)
  cp -R "$src". "$work"/
  git -C "$work" init -q
  git -C "$work" add -A
  git -C "$work" commit -qm "Initial $name"
  if [ "$name" = svc ]; then
    git -C "$work" checkout -qb feature-x
    echo "feature-x" > "$work/FEATURE"
    git -C "$work" add -A
    git -C "$work" commit -qm "Add feature-x"
    git -C "$work" checkout -q main
  fi
  git clone -q --bare "$work" "$root/$name.git"
  git -C "$root/$name.git" config daemon.receivepack true
  rm -rf "$work"
done
exec git daemon --reuseaddr --base-path="$root" --export-all --enable=receive-pack --informative-errors "$root"
