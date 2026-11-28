use std::io::Write;
use std::time::{Duration, Instant};

pub mod board;
use board::*;

pub mod attacks;

mod eval;

mod tt;
use tt::*;

mod zobrist;

const MAX_DEPTH: usize = 128;

pub struct Config {
    threads: usize,
    hash: usize,
}

pub struct Engine {
    config: Config,
    board: Board,
    tt: TranspositionTable,
    nodes: u64,
    pv: Vec<[Option<Move>; MAX_DEPTH]>,
    pv_len: [usize; MAX_DEPTH],
    prev_pv: Vec<[Option<Move>; MAX_DEPTH]>,
    prev_pv_len: [usize; MAX_DEPTH],
    acc: Vec<eval::Accumulator>,
    nnue: Box<eval::Nnue>,
    start: Instant,
    time: Duration,
    use_time: bool,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        let nnue = eval::Nnue::from_bytes(include_bytes!("../nnue.bin"));
        let hash = config.hash;
        let mut engine = Self {
            config,
            board: Board::new(),
            tt: TranspositionTable::new(hash),
            acc: vec![eval::Accumulator::new(&nnue); MAX_DEPTH + 1],
            nnue,
            nodes: 0,
            pv: vec![[None; MAX_DEPTH]; MAX_DEPTH],
            pv_len: [0; MAX_DEPTH],
            prev_pv: vec![[None; MAX_DEPTH]; MAX_DEPTH],
            prev_pv_len: [0; MAX_DEPTH],
            start: Instant::now(),
            time: Duration::new(0, 0),
            use_time: false,
        };
        engine.refresh_acc();
        engine
    }

    pub fn set_hash(&mut self, hash: usize) {
        self.config.hash = hash;
        self.tt = TranspositionTable::new(hash);
    }

    /// Full rebuild from the board.
    fn fresh_acc(&self) -> eval::Accumulator {
        let mut acc = eval::Accumulator::new(&self.nnue);
        let pieces = self.board.get_board();
        let kings = eval::king_squares(&pieces);
        for p in 0..2 {
            acc.refresh(&self.nnue, p, &pieces, &kings);
        }
        acc
    }

    /// make_move + accumulator update for the child at ply + 1.
    fn make(&mut self, mv: Move, ply: usize) -> Undo {
        let undo = self.board.make_move(mv);
        self.acc[ply + 1] = self.acc[ply];
        update_acc(&mut self.acc[ply + 1], &self.nnue, &self.board, &undo);

        #[cfg(debug_assertions)]
        assert!(
            self.fresh_acc() == self.acc[ply + 1],
            "NNUE accumulator mismatch after {mv}"
        );

        undo
    }

    fn refresh_acc(&mut self) {
        self.acc[0] = self.fresh_acc();
    }

    pub fn newgame(&mut self) {
        self.board = Board::new();
        self.refresh_acc();
    }

    pub fn position_startpos(&mut self) {
        self.board.position_startpos();
        self.refresh_acc();
    }

    pub fn position_startpos_moves(&mut self, moves: &[&str]) {
        self.board.position_startpos_moves(moves);
        self.refresh_acc();
    }

    pub fn position_fen(&mut self, fen: &[&str]) {
        self.board.position_fen(fen);
        self.refresh_acc();
    }

    pub fn go(&mut self, wtime: u64, btime: u64, _winc: u64, _binc: u64) {
        self.time = match self.board.get_turn() {
            true => Duration::from_millis(wtime / 30),
            false => Duration::from_millis(btime / 30),
        };

        //println!("wtime {} btime {} winc {} binc {}", wtime, btime, winc, binc);

        self.use_time = true;

        self.go_depth(MAX_DEPTH);

        self.use_time = false;
    }

    fn should_stop(&mut self) -> bool {
        if self.start.elapsed() >= self.time && self.use_time {
            return true;
        } else {
            return false;
        }
    }

    pub fn go_depth(&mut self, depth: usize) {
        let mut bestmove = None;
        let mut score;
        self.start = Instant::now();
        self.nodes = 0;

        for i in 0..depth {
            (bestmove, score) = self.search(i + 1);

            if bestmove == None {
                println!("bestmove {}", self.prev_pv[0][0].unwrap_or(Move::NONE));
                use std::io::Write;
                let _ = std::io::stdout().flush();
                return;
            }

            let time = self.start.elapsed().as_millis();
            let nps = if time > 0 {
                self.nodes * 1000 / time as u64
            } else {
                0
            };

            if score >= eval::MATE - (i + 1) as i32 {
                let mate_ply = eval::MATE - score;
                let mate_moves = (mate_ply + 1) / 2;

                print!(
                    "info depth {} hashfull {} score mate {} nodes {} nps {} time {} pv ",
                    i + 1,
                    self.tt.hashfull(),
                    mate_moves,
                    self.nodes,
                    nps,
                    time
                );

                for i in 0..self.pv_len[0] {
                    print!("{} ", self.pv[0][i].unwrap());
                }

                println!();
            } else if score <= -eval::MATE + (i + 1) as i32 {
                let mate_ply = eval::MATE + score;
                let mate_moves = (mate_ply + 1) / 2;

                print!(
                    "info depth {} hashfull {} score mate -{} nodes {} nps {} time {} pv ",
                    i + 1,
                    self.tt.hashfull(),
                    mate_moves,
                    self.nodes,
                    nps,
                    time
                );

                for i in 0..self.pv_len[0] {
                    print!("{} ", self.pv[0][i].unwrap());
                }

                println!();
            } else {
                print!(
                    "info depth {} hashfull {} score cp {} nodes {} nps {} time {} pv ",
                    i + 1,
                    self.tt.hashfull(),
                    score,
                    self.nodes,
                    nps,
                    time
                );

                for i in 0..self.pv_len[0] {
                    print!("{} ", self.pv[0][i].unwrap());
                }

                println!();
            }
        }

        println!("bestmove {}", bestmove.unwrap());
        let _ = std::io::stdout().flush();
    }

    pub fn eval(&self) -> i32 {
        return self.nnue.evaluate(&self.acc[0], self.board.get_turn());
    }

    fn perft(&mut self, depth: usize, moves_array: &mut Vec<MoveArray>) -> u64 {
        if depth == 0 {
            return 1;
        }

        moves_array[depth].empty();
        self.board.generate_moves(&mut moves_array[depth]);

        if depth == 1 {
            return moves_array[depth].len() as u64;
        }

        let mut nodes = 0;

        if depth == 2 {
            unsafe {
                let ptr = moves_array.as_mut_ptr().add(depth);
                for mv in ptr.as_ref().unwrap() {
                    moves_array[depth - 1].empty();
                    let undo = self.board.make_move(*mv);
                    self.board.generate_moves(&mut moves_array[depth - 1]);
                    nodes += moves_array[depth - 1].len() as u64;
                    self.board.unmake_move(undo);
                }
            }
            return nodes;
        }

        unsafe {
            let ptr = moves_array.as_mut_ptr().add(depth);
            for mv in ptr.as_ref().unwrap() {
                let undo = self.board.make_move(*mv);

                nodes += self.perft(depth - 1, moves_array);

                self.board.unmake_move(undo);
            }
        }

        nodes
    }

    pub fn perft_divide(&mut self, depth: usize) {
        let mut moves = MoveArray::new();
        self.board.generate_moves(&mut moves);

        let mut moves_array = vec![MoveArray::new(); depth];

        let mut total = 0u64;

        let time = Instant::now();

        for mv in &moves {
            let undo = self.board.make_move(*mv);

            let nodes = self.perft(depth - 1, &mut moves_array);

            self.board.unmake_move(undo);

            println!("{}: {}", mv, nodes);

            total += nodes;
        }

        println!("\nNodes searched: {}", total);
        println!("Time: {} ms", time.elapsed().as_millis());
    }

    fn search(&mut self, depth: usize) -> (Option<Move>, i32) {
        let mut best_move = None;
        let mut best_score = -eval::INF;
        let mut alpha = -eval::INF;

        self.prev_pv = self.pv.clone();
        self.prev_pv_len = self.pv_len;

        self.pv_len.fill(0);

        let mut moves = MoveArray::new();
        self.board.generate_moves(&mut moves);

        // Previous iteration's best root move goes first.
        let pv_move = if self.prev_pv_len[0] > 0 {
            self.prev_pv[0][0]
        } else {
            None
        };

        moves.order_pv_move(pv_move, 0);

        for (move_index, mv) in (&moves).into_iter().enumerate() {
            if self.should_stop() && depth > 1 {
                return (None, 0);
            }

            let undo = self.make(*mv, 0);

            let score = if move_index == 0 {
                // First root move: full window.
                match self.negamax(depth - 1, -eval::INF, -alpha, 1, true) {
                    Some(score) => -score,
                    None => {
                        self.board.unmake_move(undo);
                        return (None, 0);
                    }
                }
            } else {
                // Later root moves: null-window search.
                let mut score = match self.negamax(depth - 1, -alpha - 1, -alpha, 1, false) {
                    Some(score) => -score,
                    None => {
                        self.board.unmake_move(undo);
                        return (None, 0);
                    }
                };

                // Re-search if this move beats alpha.
                if score > alpha && score < eval::INF {
                    score = match self.negamax(depth - 1, -eval::INF, -alpha, 1, true) {
                        Some(score) => -score,
                        None => {
                            self.board.unmake_move(undo);
                            return (None, 0);
                        }
                    };
                }

                score
            };

            if score > best_score {
                best_score = score;
                best_move = Some(*mv);

                self.pv[0][0] = Some(*mv);

                let child_len = self.pv_len[1];

                for i in 0..child_len {
                    self.pv[0][i + 1] = self.pv[1][i];
                }

                self.pv_len[0] = child_len + 1;
            }

            alpha = alpha.max(score);

            self.board.unmake_move(undo);
        }
        (best_move, best_score)
    }

    fn negamax(
        &mut self,
        depth: usize,
        mut alpha: i32,
        mut beta: i32,
        ply: usize,
        pv_node: bool,
    ) -> Option<i32> {
        self.pv_len[ply] = 0;

        self.nodes += 1;

        if depth == 0 {
            return Some(self.nnue.evaluate(&self.acc[ply], self.board.get_turn()));
        }

        let key = self.board.zobrist_hash();

        let alpha_original = alpha;
        let beta_original = beta;

        let mut tt_move = None;
        let mut best_move = None;

        if let Some(entry) = self.tt.probe(key) {
            tt_move = entry.best_move;

            if !pv_node && entry.depth >= depth {
                let tt_score = score_from_tt(entry.score, ply);

                match entry.bound {
                    Bound::Exact => return Some(tt_score),

                    Bound::Lower => {
                        alpha = alpha.max(tt_score);
                    }

                    Bound::Upper => {
                        beta = beta.min(tt_score);
                    }
                }

                if alpha >= beta {
                    return Some(tt_score);
                }
            }
        }
        let mut moves = MoveArray::new();
        self.board.generate_moves(&mut moves);

        if moves.is_empty() {
            let score = if self.board.is_in_check(self.board.get_turn()) {
                -eval::MATE + ply as i32
            } else {
                eval::REMIS
            };

            self.tt.store(TTEntry {
                key,
                depth,
                score: score_to_tt(score, ply),
                bound: Bound::Exact,
                best_move: None,
            });

            return Some(score);
        }

        let pv_move = if self.prev_pv_len[ply] > 0 {
            self.prev_pv[ply][0]
        } else {
            None
        };

        moves.order_moves(&self.board, pv_move, tt_move);

        let mut best_score = -eval::INF;

        for (move_index, mv) in moves.into_iter().enumerate() {
            if self.should_stop() {
                return None;
            }

            let undo = self.make(*mv, ply);

            let score = if move_index == 0 {
                // First move: search the full window.
                match self.negamax(depth - 1, -beta, -alpha, ply + 1, pv_node) {
                    Some(score) => -score,
                    None => {
                        self.board.unmake_move(undo);
                        return None;
                    }
                }
            } else {
                // Later moves: first search a null window.
                let mut score = match self.negamax(depth - 1, -alpha - 1, -alpha, ply + 1, false) {
                    Some(score) => -score,
                    None => {
                        self.board.unmake_move(undo);
                        return None;
                    }
                };

                // If this move might improve alpha, research it
                // with the full window to obtain a reliable PV.
                if pv_node && score > alpha && score < beta {
                    score = match self.negamax(depth - 1, -beta, -alpha, ply + 1, true) {
                        Some(score) => -score,
                        None => {
                            self.board.unmake_move(undo);
                            return None;
                        }
                    };
                }

                score
            };

            if score > best_score {
                best_score = score;
                best_move = Some(*mv);
            }

            if score > alpha {
                alpha = score;

                // Build this node's PV from the improving move
                // and the child's PV.
                self.pv[ply][0] = Some(*mv);

                let child_len = self.pv_len[ply + 1];

                for i in 0..child_len {
                    self.pv[ply][i + 1] = self.pv[ply + 1][i];
                }

                self.pv_len[ply] = child_len + 1;
            }

            self.board.unmake_move(undo);

            if alpha >= beta {
                break;
            }
        }
        // Classify the result against the ORIGINAL search window.
        let bound = if best_score <= alpha_original {
            Bound::Upper
        } else if best_score >= beta_original {
            Bound::Lower
        } else {
            Bound::Exact
        };

        self.tt.store(TTEntry {
            key,
            depth: depth,
            score: score_to_tt(best_score, ply),
            bound,
            best_move,
        });

        Some(best_score)
    }
}

impl Config {
    pub fn new(threads: usize, hash: usize) -> Self {
        Self { threads, hash }
    }
}

fn update_acc(acc: &mut eval::Accumulator, net: &eval::Nnue, board: &Board, undo: &Undo) {
    let pieces = board.get_board();
    let kings = eval::king_squares(&pieces); // post-move king squares

    let mv = undo.mv;
    let piece = undo.moved_piece;
    let (color, pt) = (piece / 6, piece % 6);
    let (from, to) = (mv.from() as usize, mv.to() as usize);

    for p in 0..2usize {
        // This side's king moved (incl. castling): all its features changed.
        if pt == 5 && p == color as usize {
            acc.refresh(net, p, &pieces, &kings);
            continue;
        }

        acc.sub(net, p, &kings, color, pt, from);

        let placed = match mv.move_type() {
            Move::MVTP_PROMOTION | Move::MVTP_PROMOTION_CAPTURE => mv.promotion(),
            _ => piece,
        };
        acc.add(net, p, &kings, placed / 6, placed % 6, to);

        if undo.captured_piece != NN && undo.captured_square != u8::MAX {
            let cp = undo.captured_piece;
            acc.sub(
                net,
                p,
                &kings,
                cp / 6,
                cp % 6,
                undo.captured_square as usize,
            );
        }

        // Castling also moves the rook (piece type 3).
        match mv.move_type() {
            Move::MVTP_CASTLE_KING_SIDE => {
                acc.sub(net, p, &kings, color, 3, to + 1);
                acc.add(net, p, &kings, color, 3, to - 1);
            }
            Move::MVTP_CASTLE_QUEEN_SIDE => {
                acc.sub(net, p, &kings, color, 3, to - 2);
                acc.add(net, p, &kings, color, 3, to + 1);
            }
            _ => {}
        }
    }
}

#[inline]
fn score_to_tt(score: i32, ply: usize) -> i32 {
    const MATE_THRESHOLD: i32 = eval::MATE - 1000;

    if score >= MATE_THRESHOLD {
        score + ply as i32
    } else if score <= -MATE_THRESHOLD {
        score - ply as i32
    } else {
        score
    }
}

#[inline]
fn score_from_tt(score: i32, ply: usize) -> i32 {
    const MATE_THRESHOLD: i32 = eval::MATE - 1000;

    if score >= MATE_THRESHOLD {
        score - ply as i32
    } else if score <= -MATE_THRESHOLD {
        score + ply as i32
    } else {
        score
    }
}
