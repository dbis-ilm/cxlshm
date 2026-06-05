use hashbrown::HashMap;

#[derive(Debug, Clone, Copy)]
pub struct RowPayload(u64);

// Always used as the build side -> should be smaller than the other table
#[derive(Debug)]
pub struct TableARow {
    pub pkey: u64,
    pub row_a: RowPayload,
}

// Always used as the probe side -> should be bigger than the other table
#[derive(Debug, Clone, Copy)]
pub struct TableBRow {
    pub fkey: u64,
    pub row_b: RowPayload,
}

#[derive(Debug)]
pub struct SimpleHashJoin {
    hm: HashMap<u64, Vec<*const RowPayload>>,
}

impl SimpleHashJoin {
    pub fn new() -> Self {
        Self { hm: HashMap::new() }
    }
    pub fn build(&mut self, build_table: &Vec<TableARow>) {
        for i in build_table {
            self.hm.entry(i.pkey).or_default().push(&i.row_a);
        }
    }

    pub fn probe(&self, probe_side: &Vec<TableBRow>) -> Vec<(TableBRow, RowPayload)> {
        let mut result = vec![];
        for i in probe_side {
            if let Some(get) = self.hm.get(&i.fkey) {
                for j in get {
                    result.push((*i, unsafe { **j }));
                }
            }
        }
        result
    }
}

fn main() {
    let build_side = vec![
        TableARow {
            pkey: 1,
            row_a: RowPayload(41),
        },
        TableARow {
            pkey: 2,
            row_a: RowPayload(42),
        },
        TableARow {
            pkey: 2,
            row_a: RowPayload(43),
        },
        TableARow {
            pkey: 4,
            row_a: RowPayload(44),
        },
        TableARow {
            pkey: 1,
            row_a: RowPayload(45),
        },
    ];

    let probe_side = vec![
        TableBRow {
            fkey: 1,
            row_b: RowPayload(51),
        },
        TableBRow {
            fkey: 2,
            row_b: RowPayload(52),
        },
        TableBRow {
            fkey: 3,
            row_b: RowPayload(53),
        },
    ];

    let mut hj = SimpleHashJoin::new();
    hj.build(&build_side);
    let res = hj.probe(&probe_side);
    for i in res {
        println!("{i:?}");
    }
}
