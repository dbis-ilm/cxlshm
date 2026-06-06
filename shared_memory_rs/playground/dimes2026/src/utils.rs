use clap::Parser;

/// Search for a pattern in a file and display the lines that contain it.
#[derive(Debug, Clone, Copy, Parser)]
pub struct Cli {
    /// 0 => baseline, 1 => CXL with 1 Host, n => CXL with n Hosts
    #[arg(short, long, default_value_t = 0)]
    pub num_hosts: u16,

    /// Capacity parameter when creating the hashtable
    #[arg(short, long, default_value_t = 16)]
    pub buckets: u16,
}


#[derive(Debug, Clone, Copy)]
pub struct RowID(pub u64);
impl RowID{
    pub fn from_value(v:u64) -> Self {RowID(v)}
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub struct JoinKey(pub u64);

// Always used as the build side -> should be smaller than the other table
#[derive(Debug)]
pub struct TableARow {
    pub row_a: RowID,
    pub join_key_a: JoinKey,
}

// Always used as the probe side -> should be bigger than the other table
#[derive(Debug, Clone, Copy)]
pub struct TableBRow {
    pub row_b: RowID,
    pub join_key_b: JoinKey,
}


pub fn get_build_table_simple() -> Vec<TableARow> {
    let start_row_id: u64 = 1000_0000;
    vec![
        TableARow {
            join_key_a: JoinKey(1),
            row_a: RowID(start_row_id),
        },
        TableARow {
            join_key_a: JoinKey(2),
            row_a: RowID(start_row_id+1),
        },
        TableARow {
            join_key_a: JoinKey(2),
            row_a: RowID(start_row_id+2),
        },
        TableARow {
            join_key_a: JoinKey(4),
            row_a: RowID(start_row_id+3),
        },
        TableARow {
            join_key_a: JoinKey(1),
            row_a: RowID(start_row_id+4),
        },
    ]
}

pub fn get_probe_table_simple() -> Vec<TableBRow> {
    let start_row_id: u64 = 8000_0000;
    vec![
        TableBRow {
            join_key_b: JoinKey(1),
            row_b: RowID(start_row_id+1),
        },
        TableBRow {
            join_key_b: JoinKey(2),
            row_b: RowID(start_row_id+2),
        },
        TableBRow {
            join_key_b: JoinKey(3),
            row_b: RowID(start_row_id+3),
        },
    ]
}


pub trait HashJoinRunner {
    // TODO return value should be an iterator yielding the rows
    fn run_hj(&mut self, build_table: &Vec<TableARow>, probe_table: &Vec<TableBRow>) -> Box<dyn Iterator<Item = (RowID, RowID)>>;
}
