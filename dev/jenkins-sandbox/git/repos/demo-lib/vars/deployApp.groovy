def call(Map args = [:]) {
    echo "pretend deploy of ${args.name ?: 'app'} to ${args.target ?: 'dev'}"
}
