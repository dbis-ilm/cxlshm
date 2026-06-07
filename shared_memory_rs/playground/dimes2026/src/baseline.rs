use crate::utils::Cli;
use crate::utils::HashJoinRunner;
use crate::utils::JoinKey;
use crate::utils::RowID;
use crate::utils::TableARow;
use crate::utils::TableBRow;
use shm_cxl::utils::FnvBuildHasher;
use shm_cxl::utils::FnvHashMap;

#[derive(Debug)]
pub struct SimpleHashJoin {
    args: Cli,
    hm: FnvHashMap<JoinKey, Vec<(JoinKey, RowID)>>,
}

impl SimpleHashJoin {
    pub fn new(args: Cli) -> Self {
        Self {
            args,
            hm: FnvHashMap::with_capacity_and_hasher(args.ht_buckets.into(), FnvBuildHasher::new()),
        }
    }
}
impl HashJoinRunner for SimpleHashJoin {
    fn build(&mut self, build_table: &Vec<TableARow>) {
        for i in build_table {
            self.hm
                .entry(i.join_key_a)
                .or_insert(Vec::with_capacity(self.args.ht_bucket_capacity))
                .push((i.join_key_a, i.row_a));
        }
    }

    fn probe(&self, probe_side: &Vec<TableBRow>) -> Vec<(RowID, RowID)> {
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
