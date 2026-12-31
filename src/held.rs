use crate::{Locked, Table};

#[derive(Default)]
pub struct Tables(Vec<(usize, Locked)>);

impl Tables {
    pub fn find(&self, number: usize) -> Result<usize, usize> {
        let is_after = |(last, _): &(usize, _)| *last < number;
        if self.0.last().is_none_or(is_after) {
            return Err(self.0.len());
        }
        let guess = number.wrapping_sub(self.0[0].0);
        if self.0.get(guess).is_some_and(|(held, _)| *held == number) {
            return Ok(guess);
        }
        self.0.binary_search_by_key(&number, |(number, _)| *number)
    }

    pub fn has(&self, number: usize) -> bool {
        self.find(number).is_ok()
    }

    pub fn has_all(&self, sorted: &[usize]) -> bool {
        let mut held = self.numbers();
        sorted
            .iter()
            .all(|wanted| held.any(|number| number == *wanted))
    }

    pub fn get(&self, number: usize) -> Option<&Table> {
        let place = self.find(number).ok()?;
        Some(&self.0[place].1)
    }

    pub fn at(&mut self, place: usize) -> &mut Table {
        &mut self.0[place].1
    }

    pub fn pair(&mut self, first: usize, second: usize) -> Option<[&mut Table; 2]> {
        let places = [self.find(first).ok()?, self.find(second).ok()?];
        let pair = self.0.get_disjoint_mut(places).ok()?;
        Some(pair.map(|(_, table)| &mut **table))
    }

    pub fn reserve(&mut self, count: usize) {
        self.0.reserve(count);
    }

    pub fn insert(&mut self, place: usize, number: usize, table: Locked) {
        self.0.insert(place, (number, table));
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn keep_if(&mut self, is_kept: bool) {
        self.0.retain(|_| is_kept);
    }

    pub fn numbers(&self) -> impl Iterator<Item = usize> {
        self.0.iter().map(|(number, _)| *number)
    }

    pub fn values(&self) -> impl Iterator<Item = &Table> {
        self.0.iter().map(|(_, table)| &**table)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Table> {
        self.0.iter_mut().map(|(_, table)| &mut **table)
    }
}
