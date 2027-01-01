const MAIN_STACK_SIZE: usize = 8 * 1024 * 1024;

fn main() {
    let spawned = std::thread::Builder::new()
        .name("main".to_owned())
        .stack_size(MAIN_STACK_SIZE)
        .spawn(|| -> () { abapreach::extension::run_main(abapreach::extension::Registry::new()) });

    match spawned {
        Ok(handle) => {
            if handle.join().is_err() {
                std::process::exit(101);
            }
        }
        Err(error) => {
            eprintln!("failed to spawn the main thread: {error}");
            std::process::exit(1);
        }
    }
}
