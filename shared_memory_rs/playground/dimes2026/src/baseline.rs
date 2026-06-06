use crate::utils::HashJoinRunner;
use crate::utils::JoinKey;
use crate::utils::RowID;
use crate::utils::TableARow;
use crate::utils::TableBRow;
use crate::utils::Cli;
use shm_cxl::utils::FnvHashMap;
use shm_cxl::utils::FnvBuildHasher;

#[derive(Debug)]
pub struct SimpleHashJoin {
    args: Cli,
    hm: FnvHashMap<JoinKey, Vec<(JoinKey, RowID)>>,
}

impl SimpleHashJoin {
    pub fn new(args: Cli) -> Self {
        Self {
            args,
            hm: FnvHashMap::with_capacity_and_hasher(args.buckets.into(), FnvBuildHasher::new()),
        }
    }
    pub fn build(&mut self, build_table: &Vec<TableARow>) {
        for i in build_table {
            self.hm.entry(i.join_key_a).or_default().push((i.join_key_a,i.row_a));
        }
    }

    pub fn probe(&self, probe_side: &Vec<TableBRow>) -> Vec<(RowID, RowID)> {
        let mut result = vec![];
        for i in probe_side {
            if let Some(get) = self.hm.get(&i.join_key_b) {
                for j in get {
                    result.push((i.row_b, { *j }.1));
                }
            }
        }
        result
    }
}
impl HashJoinRunner for SimpleHashJoin{
    fn run_hj(&mut self, build_table: &Vec<TableARow>, probe_table: &Vec<TableBRow>) -> Box<dyn Iterator<Item = (RowID, RowID)>> {
        self.build(build_table);
        Box::new(self.probe(probe_table).into_iter())
    }
}
