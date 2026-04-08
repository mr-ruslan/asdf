fn main() {
    tonic_build::configure()
        .build_server(false) // ASDF is the client; backends implement the server
        .compile_protos(&["../proto/executor.proto"], &["../proto"])
        .expect("failed to compile executor.proto");
}
