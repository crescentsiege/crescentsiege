//! ISV-110 (Q-1700): the item-log rows an executed trade writes.

use super::storage_checks::transfer_world_on_file;
use super::*;

/// ISV-076, ISV-110 (Q-1700): an executed trade logs each thing it moves twice, `trade_out` for
/// the giver and `trade_in` for the receiver, both from the giver to the receiver: Sender's 3
/// of its stack (item 2001) and Receiver's 10 money.
#[tokio::test]
async fn isv_076_110_an_executed_trade_logs_out_for_the_giver_and_in_for_the_receiver() {
    let _timed = Timed::start("trade_log_rows");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let world = transfer_world_on_file(TRADE, &db).await;
    let mut pair = Pair::start_on(world, 1, |_| vec![instance(1, 0, 101, 2001, 5)]).await;
    pair.endpoints().await;
    pair.b.decide_trade().unwrap();
    pair.end(TradeReason::Done).await;

    let sql = rusqlite::Connection::open(&db).unwrap();
    type Row = (String, Option<i64>, Option<i64>, Option<i64>, Option<i64>, i64);
    let rows: Vec<Row> = sql
        .prepare(
            "SELECT kind, from_character, to_character, item, count, money FROM item_log \
             WHERE kind IN ('trade_out', 'trade_in') ORDER BY id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let sender = Some(i64::try_from(pair.a_id.0).unwrap());
    let receiver = Some(i64::try_from(pair.b_id.0).unwrap());
    assert_eq!(
        rows,
        [
            ("trade_out".to_owned(), sender, receiver, Some(2001), Some(3), 0),
            ("trade_in".to_owned(), sender, receiver, Some(2001), Some(3), 0),
            ("trade_out".to_owned(), receiver, sender, None, None, 10),
            ("trade_in".to_owned(), receiver, sender, None, None, 10),
        ]
    );
    pair.world.end().await;
}
