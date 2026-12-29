//! What a player sees, for the tick: it asks for every entity near every player.

/// The entities a player sees, by ascending id, each with when its next pose is due to them (the distance rates, on the
/// shared clock; None: at once). The tick goes through the entities by ascending id too, so it walks along this list
/// instead of looking each one up.
#[derive(Debug, Default)]
pub struct Seen(Vec<(u16, Option<u32>)>);

impl Seen {
    pub fn contains(&self, net: u16) -> bool {
        self.0.binary_search_by_key(&net, |s| s.0).is_ok()
    }

    /// Whether it was there.
    pub fn remove(&mut self, net: u16) -> bool {
        self.0.binary_search_by_key(&net, |s| s.0).map(|at| self.0.remove(at)).is_ok()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// `net` comes after all it holds.
    pub fn push(&mut self, net: u16, due: Option<u32>) {
        debug_assert!(self.0.last().is_none_or(|l| l.0 < net), "ascending, once each");
        self.0.push((net, due));
    }

    /// Ascending.
    pub fn ids(&self) -> impl Iterator<Item = u16> + '_ {
        self.0.iter().map(|s| s.0)
    }

    /// Goes on from `at`, where the last call stopped, to `net` (more than the last call's): when its next pose is due,
    /// None when it is not there.
    pub fn walk_to(&self, at: &mut usize, net: u16) -> Option<Option<u32>> {
        while self.0.get(*at).is_some_and(|s| s.0 < net) {
            *at += 1;
        }
        self.0.get(*at).filter(|s| s.0 == net).map(|s| s.1)
    }

    /// Those that are not in `now`, ascending.
    pub fn not_in<'a>(&'a self, now: &'a Seen) -> impl Iterator<Item = u16> + 'a {
        let mut at = 0;
        self.ids().filter(move |&net| now.walk_to(&mut at, net).is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::Seen;

    #[test]
    fn it_is_walked_as_it_is_looked_up() {
        let mut a = Seen::default();
        let mut b = Seen::default();
        (1..=9).for_each(|n| a.push(n * 10, (n % 2 == 0).then_some(u32::from(n))));
        [5, 20, 30, 95].into_iter().for_each(|n| b.push(n, None));
        let mut at = 0;
        for net in 0..100 {
            let found = a.walk_to(&mut at, net);
            assert_eq!(found.is_some(), a.contains(net), "{net}");
            assert_eq!(found.flatten(), (net % 20 == 0 && net > 0).then_some(u32::from(net / 10)), "{net}");
        }
        assert_eq!(a.not_in(&b).collect::<Vec<_>>(), [10, 40, 50, 60, 70, 80, 90]);
        assert_eq!(b.not_in(&a).collect::<Vec<_>>(), [5, 95]);
        assert!(a.remove(50) && !a.remove(50) && !a.contains(50) && a.contains(60));
        assert_eq!(a.ids().count(), 8);
    }
}
