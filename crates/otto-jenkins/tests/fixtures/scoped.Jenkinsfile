pipeline {
    agent { label 'linux' }
    options {
        timeout(time: 10, unit: 'MINUTES')
        buildDiscarder(logRotator(numToKeepStr: '5'))
    }
    parameters {
        string(name: 'ENV', defaultValue: 'dev')
        string(name: 'TARGET', defaultValue: 'staging')
    }
    environment {
        TARGET = "eu-${params.TARGET}"
    }
    stages {
        stage('Build') {
            environment {
                VERSION = '1.0'
            }
            steps {
                sh "echo OUT build version=${VERSION} env=${params.ENV}"
                sh 'mkdir -p sub && cd sub && echo OUT cwd=$(basename $PWD)'
                sh 'echo OUT cwd=$(basename $PWD)'
                sh 'export X=1; Y=2; echo OUT set'
                sh 'echo OUT x=${X:-unset} y=${Y:-unset}'
                sh 'exit 0'
                sh 'echo OUT after-exit'
            }
        }
        stage('Deploy') {
            steps {
                script {
                    def VERSION = '2.0'
                    sh "echo OUT deploy version=${VERSION} env=${params.ENV}"
                }
                script {
                    docker.withRegistry('https://quay.io') {
                        docker.image('prometheus/busybox').pull()
                    }
                }
                sh "echo OUT ship target=${params.TARGET}"
                withEnv(['ENV=prod']) {
                    sh "echo OUT tag env=${params.ENV}"
                }
            }
        }
    }
}
