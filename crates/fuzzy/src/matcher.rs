use std::sync::Mutex;
use std::thread;

static MATCHERS: Mutex<Vec<nucleo::Matcher>> = Mutex::new(Vec::new());

pub(crate) const LENGTH_PENALTY: f64 = 0.01;

fn pool_cap() -> usize {
    thread::available_parallelism().map_or(8, std::num::NonZero::get).max(1)
}

pub(crate) fn get_matcher(config: nucleo::Config) -> nucleo::Matcher {
    let mut matchers = MATCHERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match matchers.pop() {
        Some(mut matcher) => {
            matcher.config = config;
            matcher
        }
        None => nucleo::Matcher::new(config),
    }
}

pub(crate) fn return_matcher(matcher: nucleo::Matcher) {
    let mut pool = MATCHERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if pool.len() < pool_cap() {
        pool.push(matcher);
    }
}

pub(crate) fn get_matchers(n: usize, config: &nucleo::Config) -> Vec<nucleo::Matcher> {
    let mut matchers: Vec<_> = {
        let mut pool = MATCHERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let available = pool.len().min(n);
        pool.drain(..available)
            .map(|mut matcher| {
                matcher.config = config.clone();
                matcher
            })
            .collect()
    };
    matchers.resize_with(n, || nucleo::Matcher::new(config.clone()));
    matchers
}

pub(crate) fn return_matchers(matchers: Vec<nucleo::Matcher>) {
    let cap = pool_cap();
    let mut pool = MATCHERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let space = cap.saturating_sub(pool.len());
    pool.extend(matchers.into_iter().take(space));
}
