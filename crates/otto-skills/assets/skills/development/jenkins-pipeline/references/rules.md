# Pipeline rules and shared-library layout

The rule IDs are stable (Otto's pipeline-rule design); where Otto's editor
checks a rule it reports it under the same ID.

| ID | Finding | Do instead |
|---|---|---|
| JX001 | A credential variable in a double-quoted `sh` / `bat` / `powershell` string | Single quotes: `sh 'curl -u "$USER:$TOKEN" …'` — the shell expands it, Groovy never sees it. |
| JX002 | `params.X` interpolated into a shell string | Single quotes and `$X` from the environment. |
| JX003 | No `options { timeout(...) }` | `timeout(time: 1, unit: 'HOURS')` for the pipeline or each stage. |
| JX004 | `agent any` / label `built-in` while the built-in node has executors | A label of a real agent; the built-in node should have 0 executors. |
| JX005 | An image without a tag or tagged `latest` | Pin a version or a digest. |
| JX006 | `JsonSlurper`, `XmlSlurper`, `readFile` parsing, `new URL(...).text`, `httpRequest` | `jq` / `curl` inside `sh` on the agent. |
| JX007 | `Jenkins.instance` / `Jenkins.getInstance()` | Nothing: pipeline code must not reach into the controller. |
| JX008 | Consecutive `sh` (or `echo`) steps | One `sh '''…'''`. |
| JX009 | No `buildDiscarder` | `buildDiscarder(logRotator(numToKeepStr: '30'))`. |
| JX010 | A static agent without workspace cleanup | `post { cleanup { cleanWs() } }` (or `deleteDir()`). |
| JX011 | A `vars/` file named after a built-in step | Another name. |
| JX012 | A `vars/` file over 64 KiB or a library over 2 MiB | Split it. |
| JX013 | An `@NonCPS` method that calls a step | Steps only in CPS code. |
| JX014 | A non-serializable value (a `=~` matcher) kept in a variable | Keep it inside an `@NonCPS` method. |
| JX015 | A `script { }` block over 30 lines | A shared-library step. |
| JX016 | `@Library('x') _` without `@version` | `@Library('x@1.4') _`. |
| JX017 | Unpinned plugins in `plugins.txt` / `jenkins-plugin-cli` | `id:version` and `--latest=false`. |
| JX018 | Agent pod YAML with `privileged: true`, a `docker.sock` hostPath or a `serviceAccountName` | An unprivileged pod without cluster rights. |
| JX019 | `input` in a stage that holds an agent | `agent` inside the stage after the input, or `when { beforeInput true }`. |

Sources: https://www.jenkins.io/doc/book/pipeline/pipeline-best-practices/,
https://www.jenkins.io/doc/book/pipeline/jenkinsfile/ (string interpolation),
https://www.jenkins.io/doc/book/pipeline/syntax/.

## Shared-library layout

```
vars/deployApp.groovy     def call(Map args) { … }  → a step: deployApp(env: 'staging')
vars/deployApp.txt        its help text
src/org/acme/Build.groovy classes (package org.acme)
resources/org/acme/x.json read with libraryResource('org/acme/x.json')
```

- Load with `@Library('lib@1.4') _` (pin the version) or the `library` step.
- Global libraries configured as trusted run outside the sandbox; folder
  libraries are always sandboxed. Write code that passes the sandbox.
- Test library steps with JenkinsPipelineUnit (`BasePipelineTest`) in the
  library's own Gradle/Maven build.
