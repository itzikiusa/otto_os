pipeline {
    agent { label 'linux' }
    environment {
        TOKEN = credentials('demo-token')
    }
    parameters {
        string(name: 'TARGET', defaultValue: 'staging', description: 'where to deploy')
    }
    stages {
        stage('Build') {
            steps {
                sh "curl -s -H \"Authorization: Bearer ${TOKEN}\" https://example.invalid/ping || true"
                sh "echo deploying to ${params.TARGET}"
                sh 'echo make'
                sh 'echo make test'
                script {
                    docker.image('node').inside {
                        sh 'node --version'
                    }
                }
            }
        }
    }
}
