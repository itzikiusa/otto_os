# The Jenkins sandbox controller: pinned LTS + pinned plugins. Configuration
# (users, matrix auth, credentials, library, seed jobs, agent node) is JCasC in
# ./casc, bind-mounted read-only so an edit applies on the next restart.
FROM jenkins/jenkins:2.580.3-lts-jdk21
COPY --chown=jenkins:jenkins plugins.txt /usr/share/jenkins/ref/plugins.txt
RUN jenkins-plugin-cli --plugin-file /usr/share/jenkins/ref/plugins.txt --latest=false
