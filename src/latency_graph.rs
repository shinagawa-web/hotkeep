use crate::measures::Spikes;

const WIDTH: usize = 80;
const HEIGHT: usize = 4;
const TOPS: [char; 3] = ['_', 'o', '#'];
const UNITS: [(u64, char); 4] = [(24 * 60 * 60, 'd'), (60 * 60, 'h'), (60, 'm'), (1, 's')];

fn show_age(age: u64) -> Vec<char> {
    let unit = UNITS.iter().position(|(size, _)| age >= *size);
    let (size, name) = UNITS[unit.unwrap_or(UNITS.len() - 1)];
    format!("{}{name}", age / size).chars().collect()
}

fn draw_column(level: usize, age: u64) -> Vec<char> {
    let (place, top) = (level / TOPS.len(), TOPS[level % TOPS.len()]);
    let rows = (0..HEIGHT).rev().map(|row| match row {
        _ if row > place => ' ',
        _ if row == place => top,
        _ => '|',
    });
    rows.chain([' ']).chain(show_age(age)).collect()
}

fn draw_columns(columns: &[Vec<char>]) -> String {
    let height = columns.iter().map(Vec::len).max().unwrap_or_default();
    let show = |row: usize| {
        let signs = columns.iter().map(move |column| column.get(row));
        let signs = signs.map(|sign| sign.copied().unwrap_or(' '));
        signs.chain(['\n']).collect::<String>()
    };
    (0..height).map(show).collect()
}

pub fn draw(event: &str, spikes: &Spikes, now: u64) -> String {
    let times = spikes.places.iter().map(|(_, millis)| *millis);
    let high = times.clone().max().unwrap_or_default();
    let low = times.min().unwrap_or_default();
    let steps = (HEIGHT * TOPS.len()) as u64;
    let columns = spikes.places.iter().map(|(time, millis)| {
        let level = (millis - low) * steps / (high - low).max(1);
        draw_column(level.min(steps - 1) as usize, now.saturating_sub(*time))
    });
    let columns: Vec<_> = columns.collect();
    let graph: Vec<_> = columns.chunks(WIDTH).map(draw_columns).collect();
    let graph = graph.join("\n");
    let most = spikes.most;
    let title = format!("{event} - high {high} ms, low {low} ms (all time high {most} ms)");
    format!("{title}\n{}\n{graph}", "-".repeat(WIDTH))
}
