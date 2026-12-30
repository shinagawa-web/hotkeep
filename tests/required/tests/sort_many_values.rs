use support::{on_connection, run};

const SIZE: usize = 300;

fn list(numbers: impl Iterator<Item = usize>) -> Vec<u8> {
    let values: Vec<_> = numbers.map(|number| number.to_string()).collect();
    let bulks = values
        .iter()
        .map(|value| format!("${}\r\n{value}\r\n", value.len()));
    format!("*{}\r\n{}", values.len(), bulks.collect::<String>()).into_bytes()
}

#[test]
fn a_long_list_by_the_values_of_other_keys() {
    on_connection(|connection| {
        let members: Vec<_> = (0..SIZE).map(|number| number.to_string()).collect();
        let push = format!("RPUSH many {}", members.join(" "));
        run(connection, &push, format!(":{SIZE}\r\n").as_bytes());
        let pairs = (0..SIZE).map(|number| format!("many-w{number} {}", SIZE - number));
        let set = format!("MSET {}", pairs.collect::<Vec<_>>().join(" "));
        run(connection, &set, b"+OK\r\n");
        let turned = list((0..SIZE).rev());
        run(connection, "SORT many BY many-w*", &turned);
        let weights = list(1..=SIZE);
        run(connection, "SORT many BY many-w* GET many-w*", &weights);
    });
}
