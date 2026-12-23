//! Where known sessions come in a search: `history-rank INDEX < QUERIES`,
//! each line `<harness>:<id><TAB><query>`; prints the place by best match,
//! `-` past the first [`DEEPEST`], and the milliseconds the first page took.

use std::io::BufRead;
use std::time::Instant;

use chasm_history::index::{Filter, Order, Searcher};

/// Sessions read of each listing, at most.
const DEEPEST: usize = 500;

fn main() {
    let index = std::env::args().nth(1).expect("usage: history-rank INDEX");
    let searcher = Searcher::open(index.as_ref()).expect("open the index");
    let browse = |query: &str, after, limit| {
        searcher
            .browse_with_titles(query, &Filter::default(), Order::Best, after, limit, &[])
            .expect("browse")
    };
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("read a query");
        let Some((wanted, query)) = line.split_once('\t') else {
            continue;
        };
        browse(query, None, 50);
        let started = Instant::now();
        let mut page = browse(query, None, 50);
        let ms = started.elapsed().as_secs_f64() * 1e3;
        let (mut place, mut read) = (None, 0);
        while place.is_none() && read < DEEPEST {
            place = (page.hits.iter())
                .position(|h| format!("{}:{}", h.harness.as_str(), h.native_id) == wanted)
                .map(|at| read + at + 1);
            read += page.hits.len();
            match page.next {
                Some(next) => page = browse(query, Some(next), 50),
                None => break,
            }
        }
        let place = place.map_or("-".to_owned(), |p| p.to_string());
        println!("{wanted}\t{query}\t{place}\t{ms:.1}");
    }
}
