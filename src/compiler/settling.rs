//! The order a build that generates one file at a time (a lone script and the modules it reaches) generates them in.
//!
//! A file is generated from what its peers' sidecars say (`metadata::merge_reached_peers_of_file`), and a peer that
//! is generated later has said nothing yet: modules that name each other, or name a type through the module that
//! re-exports it, have no order in which every file comes after its peers. So the files are visited in rounds: each
//! once, then again every file that a later one could have told something, until none reads anything new. A file whose
//! peers say what they said before is not generated again.

use crate::metadata::build_sidecars::{PeerFacts, Unwritten};
use std::path::{Path, PathBuf};

/// Files that keep changing each other's facts stop here (the start and the order are fixed, so the result is too).
const MAX_ROUNDS: usize = 8;

pub(super) struct Settling {
    files: Vec<PathBuf>,
    /// The facts each file was last generated from.
    seen: Vec<Option<PeerFacts>>,
    /// The visit (counted over all rounds) that last looked at each file, and that last generated one.
    looked: Vec<usize>,
    generated: usize,
    visit: usize,
    /// How each file's last generation failed. A failure stands only when nothing new can reach the file any more.
    failed: Vec<Option<anyhow::Error>>,
    unwritten: Unwritten,
    cache_root: PathBuf,
}

impl Settling {
    pub(super) fn new(files: Vec<PathBuf>, cache_root: &Path) -> Settling {
        Settling {
            seen: vec![None; files.len()],
            looked: vec![0; files.len()],
            failed: files.iter().map(|_| None).collect(),
            unwritten: Unwritten::of(files.iter().map(PathBuf::as_path), cache_root),
            cache_root: cache_root.to_path_buf(),
            files,
            generated: 0,
            visit: 0,
        }
    }

    /// The next file to look at; `None` when no file was generated since each was last looked at.
    pub(super) fn next(&mut self) -> Option<PathBuf> {
        let n = self.files.len();
        while self.visit < n * MAX_ROUNDS {
            let i = self.visit % n;
            self.visit += 1;
            if self.visit <= n || self.looked[i] < self.generated {
                self.looked[i] = self.visit;
                return Some(self.files[i].clone());
            }
            if self.looked.iter().all(|l| *l >= self.generated) {
                return None;
            }
        }
        None
    }

    /// Whether this is the first look at each file (its warnings are reported then, once).
    pub(super) fn first_round(&self) -> bool {
        self.visit <= self.files.len()
    }

    /// Whether the file being looked at must be generated: it was not yet, or `facts` are not what it was generated from.
    pub(super) fn is_news(&mut self, facts: PeerFacts) -> bool {
        let i = (self.visit - 1) % self.files.len();
        if self.seen[i].as_ref() == Some(&facts) {
            return false;
        }
        self.seen[i] = Some(facts);
        self.failed[i] = None;
        self.generated = self.visit;
        true
    }

    /// The sidecars of the files this build has not generated yet.
    pub(super) fn unwritten(&self) -> &Unwritten {
        &self.unwritten
    }

    /// How the visit to the current file ended.
    pub(super) fn finished(&mut self, result: anyhow::Result<()>) {
        let i = (self.visit - 1) % self.files.len();
        match result {
            Ok(()) if self.failed[i].is_none() => self.unwritten.written(&self.files[i], &self.cache_root),
            Ok(()) => {}
            Err(e) => self.failed[i] = Some(e),
        }
    }

    /// The first file's failure that stood to the end.
    pub(super) fn outcome(self) -> anyhow::Result<()> {
        self.failed.into_iter().flatten().next().map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::Settling;
    use crate::metadata::build_sidecars::PeerFacts;
    use std::path::{Path, PathBuf};

    /// Drive a settling where file `i` reads what the files `reads[i]` last said (`said`), and says what `says` answers.
    fn run(reads: &[&[usize]], mut says: impl FnMut(usize, &[Option<u64>]) -> Result<u64, String>) -> (Vec<usize>, Result<(), String>) {
        let files: Vec<PathBuf> = (0..reads.len()).map(|i| PathBuf::from(format!("m{i}.wj"))).collect();
        let mut s = Settling::new(files.clone(), Path::new("no-cache"));
        let mut said: Vec<Option<u64>> = vec![None; reads.len()];
        let mut generated = Vec::new();
        while let Some(f) = s.next() {
            let i = files.iter().position(|x| *x == f).unwrap();
            let heard: Vec<Option<u64>> = reads[i].iter().map(|&j| said[j]).collect();
            let facts: PeerFacts = reads[i].iter().filter_map(|&j| Some((files[j].clone(), said[j]?))).collect();
            if s.is_news(facts) {
                generated.push(i);
                let result = says(i, &heard);
                if let Ok(v) = result {
                    said[i] = Some(v);
                }
                s.finished(result.map(|_| ()).map_err(anyhow::Error::msg));
            }
        }
        (generated, s.outcome().map_err(|e| e.to_string()))
    }

    #[test]
    fn a_file_after_its_peers_is_generated_once() {
        assert_eq!(run(&[&[], &[0], &[0, 1]], |i, _| Ok(i as u64)), (vec![0, 1, 2], Ok(())));
    }

    #[test]
    fn a_file_before_its_peer_is_generated_again_with_what_the_peer_said() {
        assert_eq!(run(&[&[1], &[]], |i, _| Ok(i as u64)), (vec![0, 1, 0], Ok(())));
    }

    #[test]
    fn a_failure_stands_only_when_nothing_new_can_reach_the_file() {
        let needs_peer = |i: usize, heard: &[Option<u64>]| if i == 0 && heard[0].is_none() { Err("no peer yet".to_string()) } else { Ok(7) };
        assert_eq!(run(&[&[1], &[]], needs_peer), (vec![0, 1, 0], Ok(())));
        assert_eq!(run(&[&[1], &[]], |i, _| if i == 0 { Err("wrong".to_string()) } else { Ok(7) }).1, Err("wrong".to_string()));
    }

    #[test]
    fn files_that_keep_changing_each_other_stop() {
        let mut n = 0;
        let (generated, _) = run(&[&[1], &[0]], |_, _| {
            n += 1;
            Ok(n)
        });
        assert!(generated.len() <= 2 * super::MAX_ROUNDS);
    }

    /// The peer is read from its sidecar on disk at every visit, which leaves its maps in a new order each time. A caller
    /// generated before its peer is generated again once, with what the peer said, and then the build has settled.
    #[test]
    fn a_peer_read_again_from_disk_does_not_keep_the_build_going() {
        use crate::metadata::build_sidecars::{facts_of, tests::{peer_with_functions, read_back}};
        let peer = peer_with_functions(3);
        let files = vec![PathBuf::from("caller.wj"), PathBuf::from("peer.wj")];
        let mut s = Settling::new(files.clone(), Path::new("no-cache"));
        let mut peer_written = false;
        let mut caller_generations = 0;
        while let Some(f) = s.next() {
            let facts: PeerFacts = if f == files[0] && peer_written {
                std::iter::once((files[1].clone(), facts_of(&read_back(&peer)))).collect()
            } else {
                PeerFacts::new()
            };
            if s.is_news(facts) {
                if f == files[0] {
                    caller_generations += 1;
                } else {
                    peer_written = true;
                }
                s.finished(Ok(()));
            }
        }
        assert!(caller_generations <= 2, "the caller was generated {caller_generations} times");
    }
}
