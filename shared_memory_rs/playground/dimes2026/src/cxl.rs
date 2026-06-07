use crate::utils::Cli;
use crate::utils::HashJoinRunner;
use crate::utils::RowID;
use crate::utils::TableARow;
use crate::utils::TableBRow;
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::l0_api::cxl_hash_map::CXLHashMap;
use shm_cxl::l0_api::cxl_primitives::Cacheline;
use std::sync::Arc;

#[derive(Debug)]
pub struct CXLHashJoin<A>
where
    A: Allocator,
{
    args: Cli,
    hm: CXLHashMap<A>,
}

impl<A> CXLHashJoin<A>
where
    A: Allocator,
{
    pub fn new(args: Cli, base: *mut Cacheline, alloc: A) -> Self {
        Self {
            args,
            hm: CXLHashMap::try_new(
                base,
                args.ht_buckets.into(),
                args.ht_bucket_capacity.into(),
                args.num_hosts.into(),
                Arc::new(alloc),
            )
            .unwrap(),
        }
    }
}

impl<A> HashJoinRunner for CXLHashJoin<A>
where
    A: Allocator,
{
    fn build(&mut self, build_table: &Vec<TableARow>) {
        for i in (0..build_table.len()).step_by(self.args.num_hosts) {
            let e = &build_table[i];
            self.hm.insert(e.join_key_a.0, e.row_a.0);
        }
    }

    fn probe(&self, probe_side: &Vec<TableBRow>) -> Vec<(RowID, RowID)> {
        let mut result = vec![];
        for i in probe_side {
            let res = self.hm.get_values(i.join_key_b.0);
            for j in res {
                result.push((i.row_b, RowID::from_value(j.1)));
            }
        }
        result
    }
}
