// A local step adapter, not a Jenkins controller. Run from the checkout root.
// Execute the real Jenkinsfile, worker and CLI. Exercise the actual shell here
// while recording Jenkins-only calls (retention, archive and cancellation).
import groovy.json.JsonOutput
import groovy.json.JsonSlurper
import java.nio.file.Files

def root = new File('.').canonicalFile
def pipeline = new File(root, 'dev/jenkins-sandbox/saved-report/Jenkinsfile')
def cases = [
    pass: ['SUCCESS','passed',0], policy: ['FAILURE','policy_failed',1],
    incomplete: ['FAILURE','incomplete',2], invalid: ['FAILURE','invalid_input',3],
    stale: ['FAILURE','incomplete',2], retry: ['SUCCESS','passed',0],
    unavailable: ['FAILURE','worker_unavailable',null],
    timeout: ['ABORTED','timed_out',null], cancel: ['ABORTED','cancelled',null],
]
// Inject failures into a normal pass. Keep the controller's nine choices intact.
def artifacts = ['summary.json','result.json','index.html','expected.json','manifest.json','policy.json']
def noVerdict = artifacts.take(3)
def interruptedPrepare = ['beforePrepare', 'partialPrepare', 'afterPrepare']
def probes = [cancelDuringCheck:cases.cancel, pipelineTimeout:cases.cancel, interruptedMissingFile:cases.cancel,
              interruptedMismatch:cases.cancel]
interruptedPrepare.each { probes[it] = ['ABORTED',null,null] }
def exits = [signalExit:137, negativeExit:-1, wrongExit:1]
def changes = [
    'summary.json': ['"exit":0','"exit":1'],
    'result.json': ['"status":"passed"','"status":"policy_failed"'],
    'index.html': ['Open the saved','Open a different'],
    'expected.json': ['"max_age_seconds":3600','"max_age_seconds":600'],
    'manifest.json': ['"complete":true','"complete":false'],
    'policy.json': ['"max_open":1','"max_open":0'],
]
// Each failed run has an expected worker sequence, absent files and reason.
def failures = [
    prepareFailed: [[3], artifacts, 'Fixture unavailable'],
    brokenWorker: [[0,3], noVerdict, 'Saved review artifacts incomplete'],
    wrongBuild: [[0,3], noVerdict, 'Saved review artifacts incomplete'],
    missingPolicy: [[0,0], ['policy.json'], 'Saved review artifacts incomplete'],
    signalExit: [[0,137], [], 'Saved review worker unavailable'],
    negativeExit: [[0,-1], [], 'Saved review worker unavailable'],
    wrongExit: [[0,1], [], 'Saved review artifacts inconsistent'],
]
(changes.keySet() + 'missingReceipt').each { failures[it] = [[0,0], [], 'Saved review artifacts inconsistent'] }
failures.keySet().each { probes[it] = ['FAILURE',null,null] }
def script = new GroovyShell().parse(pipeline)
(cases + probes).eachWithIndex { sample, expected, number ->
    def scenario = probes.containsKey(sample) ? 'pass' : sample
    def failure = failures[sample]
    def workspace = Files.createTempDirectory('otto-jenkins-case-').toFile()
    def build = [description:'', result:null]
    def steps = [], retention = [:], archived = [], console = [], verification = []
    def interruption = new InterruptedException(sample == 'pipelineTimeout' ? 'fixture deadline' : 'fixture cancellation')
    def interrupted = false, rejected = false
    def id = (number + 1).toString()
    def dir = new File(workspace,'saved-review-' + id)
    def read = { name -> new JsonSlurper().parse(new File(dir, name)) }
    def binding = new Binding([
        params: [SAVED_CASE:scenario], env: [BUILD_NUMBER:id], currentBuild: build,
        disableConcurrentBuilds: { -> true }, buildDiscarder: { it }, parameters: { it },
        choice: { assert it.choices == cases.keySet().toList() },
        properties: { assert it.size() == 3 && it[0] },
        logRotator: { retention.putAll(it) },
        node: { label, body -> assert label == 'otto-saved-report-fixture'; body() },
        stage: { name, body -> body() },
        timeout: { opts, body ->
            assert opts == [time:2,unit:'MINUTES']
            if (sample in ['pipelineTimeout','interruptedMissingFile','interruptedMismatch']) {
                assert steps == [0]
                throw interruption
            }
            body()
        },
        input: { assert sample == 'cancel'; throw interruption }, error: { throw new IllegalStateException(it) },
        echo: { console << it },
        sh: { opts ->
            assert opts.returnStatus
            def checking = opts.script.contains(' check ')
            def preparing = opts.script.contains(' prepare ')
            def cancelling = opts.script.contains(' cancel ')
            if (preparing && sample == 'beforePrepare') throw interruption
            if (preparing && sample == 'partialPrepare') {
                assert dir.mkdir()
                new File(dir,'aggregate.json').text = '{"total":1,"open":1}'
                throw interruption
            }
            if (preparing && sample == 'prepareFailed') {
                steps << 3
                return 3
            }
            if (checking && sample == 'brokenWorker') {
                assert steps == [0] && read('expected.json').version == 1
                new File(dir, 'expected.json').text = '{'
            }
            if (checking && sample == 'wrongBuild') {
                // The expectation and manifest agree with each other but belong
                // to a different build. The worker must withhold their link.
                def expectation = read('expected.json'), manifest = read('manifest.json')
                expectation.current.build_id = manifest.build_id = '99999'
                new File(dir,'expected.json').text = JsonOutput.toJson(expectation)
                new File(dir,'manifest.json').text = JsonOutput.toJson(manifest)
            }
            def pb = new ProcessBuilder('/bin/sh', '-c', opts.script).directory(workspace).redirectErrorStream(true)
            pb.environment().clear()
            pb.environment().putAll(['PATH':System.getenv('PATH'), 'OTTO_FIXTURE_ROOT':root.path])
            def p = pb.start()
            def out = p.inputStream.text
            def exit = p.waitFor()
            assert out.empty
            if (opts.script.contains(' verify ')) {
                verification << exit
                return exit
            }
            if (checking && exits.containsKey(sample)) {
                assert exit == 0 && read('summary.json').status == 'passed'
                exit = exits[sample]
            }
            steps << exit
            if (preparing && sample == 'afterPrepare') throw interruption
            if (checking && sample == 'missingReceipt') Files.delete(new File(dir,'receipt.json').toPath())
            if (checking && changes.containsKey(sample)) {
                def artifact = new File(dir, sample)
                def (from, to) = changes[sample]
                assert artifact.text.contains(from)
                artifact.text = artifact.text.replace(from, to)
            }
            if (cancelling && sample == 'interruptedMismatch') new File(dir,'result.json').text = '{}'
            if (checking && sample == 'cancelDuringCheck') {
                // A completed child can be interrupted before Jenkins sees its exit.
                assert steps == [0,0] && read('summary.json').status == 'passed'
                assert read('result.json').status == 'passed' && new File(dir,'index.html').text.contains('href=')
                throw interruption
            }
            if ((checking && sample == 'missingPolicy') ||
                (cancelling && sample == 'interruptedMissingFile')) {
                // Drop the final member from this temporary sample only.
                assert read('summary.json').status == (checking ? 'passed' : 'cancelled')
                Files.delete(new File(dir,'policy.json').toPath())
            }
            return steps.last()
        },
        fileExists: { path ->
            // Do not show even a temporary success or report link before validation.
            assert build.result == null && build.description in ['', 'Saved review · Interrupted']
            new File(workspace, path).isFile()
        },
        archiveArtifacts: { opts ->
            assert opts.fingerprint && !opts.onlyIfSuccessful && !opts.allowEmptyArchive
            assert !failure && verification == [0]
            opts.artifacts.split(',').each { path ->
                def artifact = new File(workspace, path)
                assert artifact.isFile() && artifact.parentFile == dir
                archived << artifact.name
            }
        }
    ])
    try {
        script.binding = binding
        try { script.run() }
        catch (InterruptedException reason) {
            assert reason.is(interruption)
            interrupted = true
            build.result = 'ABORTED'
        } catch (IllegalStateException reason) {
            assert failure && reason.message == failure[2]
            assert build.description == 'Saved review · Worker unavailable'
            assert verification == (reason.message == 'Saved review artifacts inconsistent' ? [3] : [])
            rejected = true
        }
        assert retention == [numToKeepStr:'12', daysToKeepStr:'14', artifactNumToKeepStr:'6', artifactDaysToKeepStr:'7']
        if (sample in interruptedPrepare) {
            assert interrupted && build.result == 'ABORTED' && build.description == 'Saved review · Interrupted'
            assert steps == (sample == 'afterPrepare' ? [0] : [])
            assert archived.empty && console.empty && verification.empty
            assert noVerdict.every { !new File(dir, it).exists() }
            println([sample, build.result, 'interrupted', steps, 'archive skipped'].join(' '))
            return
        }
        assert interrupted == (expected[1] == 'cancelled')
        assert rejected == (expected[1] == null)
        if (rejected) {
            assert build.result == 'FAILURE'
            assert steps == failure[0]
            assert archived.empty && console.empty
            assert artifacts.findAll { !new File(dir, it).isFile() } == failure[1]
            println([sample, build.result, 'worker_unavailable', steps, 'archive skipped'].join(' '))
            return
        }
        def lostFile = sample == 'interruptedMissingFile'
        def changedFile = sample == 'interruptedMismatch'
        assert archived == (lostFile || changedFile ? [] : artifacts)
        assert verification == (lostFile ? [] : changedFile ? [3] : [0])
        def summary = read('summary.json')
        def result = read('result.json')
        assert [build.result, summary.status, summary.exit] == expected
        assert summary.version == 1 && summary.mode == 'saved_counts'
        assert result?.status == (expected[2] != null ? expected[1] : null)
        def retried = scenario in ['retry', 'unavailable']
        if (interrupted) {
            assert build.description == 'Saved review · Interrupted'
            assert result == (changedFile ? [:] : null)
            assert steps == (sample == 'cancelDuringCheck' ? [0,0,5] : [0,5])
        } else {
            if (scenario == 'invalid') assert build.description == 'Saved review · Invalid input'
            assert steps == (retried ? [0,75,scenario == 'retry' ? 0 : 6] : [0, expected[2] != null ? expected[2] : 4])
        }
        assert console == (retried ? ['Worker unavailable. Retrying once.'] : lostFile ? ['Saved review artifacts incomplete'] :
            changedFile ? ['Saved review artifacts inconsistent'] : [])
        def html = new File(dir,'index.html').text
        if (expected[2] in [0,1]) {
            assert summary.report == 'https://otto.example.invalid/api/v1/ide/projects/sample/security/scans/saved-' + id + '/report?format=markdown'
            assert html.contains('href="' + summary.report + '"') && build.description.contains('index.html')
        } else {
            assert summary.report == null && !html.contains('href=') && !build.description.contains('index.html')
        }
        println([sample, build.result, summary.status, steps, archived.empty ? 'archive skipped' : 'six artifacts'].join(' '))
    } finally { workspace.deleteDir() }
}
