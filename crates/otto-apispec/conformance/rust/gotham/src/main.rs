fn main() {
    gotham::start("127.0.0.1:8080", lightship::router()).unwrap();
}
