//! Кэш с вытеснением давно не нужного: по группе (стиль и размер) и тексту. Им живёт кэш
//! разметки текста — ключ «текст, стиль, ширина», не больше `capacity` записей.

use std::collections::HashMap;
use std::hash::Hash;

pub struct TextLru<G, V> {
    groups: HashMap<G, HashMap<String, Slot<V>>>,
    len: usize,
    capacity: usize,
    /// Часы обращений: у каждой записи — момент последнего.
    tick: u64,
}

struct Slot<V> {
    value: V,
    used: u64,
}

impl<G: Hash + Eq + Copy, V> TextLru<G, V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            groups: HashMap::new(),
            len: 0,
            capacity: capacity.max(1),
            tick: 0,
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Запись и отметка «нужна сейчас»: её вытеснят последней.
    pub fn get(&mut self, group: G, text: &str) -> Option<&V> {
        self.tick += 1;
        let slot = self.groups.get_mut(&group)?.get_mut(text)?;
        slot.used = self.tick;
        Some(&slot.value)
    }

    /// Кладёт запись; если места нет — вытесняет ту, к которой дольше всех не обращались.
    pub fn insert(&mut self, group: G, text: &str, value: V) {
        self.tick += 1;
        let used = self.tick;
        if let Some(slot) = self
            .groups
            .get_mut(&group)
            .and_then(|slot| slot.get_mut(text))
        {
            *slot = Slot { value, used };
            return;
        }
        if self.len >= self.capacity {
            self.evict();
        }
        self.groups
            .entry(group)
            .or_default()
            .insert(text.to_owned(), Slot { value, used });
        self.len += 1;
    }

    pub fn clear(&mut self) {
        self.groups.clear();
        self.len = 0;
    }

    fn evict(&mut self) {
        let oldest = self
            .groups
            .iter()
            .flat_map(|(group, slots)| {
                slots
                    .iter()
                    .map(move |(text, slot)| (slot.used, *group, text))
            })
            .min_by_key(|(used, _, _)| *used)
            .map(|(_, group, text)| (group, text.clone()));
        let Some((group, text)) = oldest else {
            return;
        };
        if let Some(slots) = self.groups.get_mut(&group) {
            if slots.remove(&text).is_some() {
                self.len -= 1;
            }
            if slots.is_empty() {
                self.groups.remove(&group);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_by_group_and_text() {
        let mut cache = TextLru::new(4);
        cache.insert(1, "время", 10);
        cache.insert(2, "время", 20);
        assert_eq!(cache.get(1, "время"), Some(&10));
        assert_eq!(cache.get(2, "время"), Some(&20));
        assert_eq!(cache.get(3, "время"), None);
        assert_eq!(cache.get(1, "другое"), None);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn evicts_the_least_recently_used() {
        let mut cache = TextLru::new(3);
        cache.insert(0, "a", 1);
        cache.insert(0, "b", 2);
        cache.insert(1, "c", 3);
        // «a» понадобилась — теперь дольше всех не нужна «b».
        assert!(cache.get(0, "a").is_some());
        cache.insert(1, "d", 4);
        assert_eq!(cache.len(), 3);
        assert!(cache.get(0, "b").is_none());
        assert!(cache.get(0, "a").is_some());
        assert!(cache.get(1, "c").is_some());
        assert!(cache.get(1, "d").is_some());
    }

    #[test]
    fn never_grows_past_capacity() {
        let mut cache = TextLru::new(512);
        for index in 0..5000 {
            cache.insert(index % 7, &index.to_string(), index);
            assert!(cache.len() <= 512);
        }
        assert_eq!(cache.len(), 512);
        // Последние вставленные на месте, первые вытеснены.
        assert_eq!(cache.get(4999 % 7, "4999"), Some(&4999));
        assert!(cache.get(0, "0").is_none());
    }

    #[test]
    fn replacing_keeps_the_count() {
        let mut cache = TextLru::new(2);
        cache.insert(0, "a", 1);
        cache.insert(0, "a", 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(0, "a"), Some(&2));
    }

    #[test]
    fn clear_empties_everything() {
        let mut cache = TextLru::new(2);
        cache.insert(0, "a", 1);
        cache.clear();
        assert_eq!(cache.len(), 0);
        assert!(cache.get(0, "a").is_none());
        cache.insert(0, "b", 2);
        assert_eq!(cache.len(), 1);
    }
}
