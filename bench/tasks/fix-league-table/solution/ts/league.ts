// League table for a football season.
//
// Rules
//
// 1. A result names the home team, the away team and the goals of each. A win
//    earns 3 points, a draw 1 point each, a defeat 0.
// 2. Two teams meet at most once at each ground. When a second result is
//    reported for the same home team and away team, it is a correction: it
//    replaces the earlier result, which no longer counts for anything.
// 3. A result between a team and itself, or one that names a team that is not
//    in the league, is ignored.
// 4. The table lists every team of the league, also teams that have not played.
// 5. Order of the table:
//      a. more points first;
//      b. then the better goal difference (goals scored minus goals conceded);
//      c. then more goals scored;
//      d. teams still level on a, b and c form a group. Inside the group, the
//         team with more points from the matches played among the teams of
//         that group comes first;
//      e. teams still level are in alphabetical order of name.
//    Rule d looks only at matches in which both teams belong to the group, and
//    it is applied once to the whole group, not again to a part of it.

export interface MatchResult {
  home: string;
  away: string;
  homeGoals: number;
  awayGoals: number;
}

export interface Row {
  team: string;
  played: number;
  won: number;
  drawn: number;
  lost: number;
  goalsFor: number;
  goalsAgainst: number;
  points: number;
}

function contains(list: string[], item: string): boolean {
  for (const entry of list) {
    if (entry === item) {
      return true;
    }
  }
  return false;
}

// The results that count: rules 2 and 3.
export function countedResults(teams: string[], results: MatchResult[]): MatchResult[] {
  const counted: MatchResult[] = [];
  for (const result of results) {
    if (result.home === result.away || !contains(teams, result.home) || !contains(teams, result.away)) {
      continue;
    }
    let replaced = false;
    for (let i = 0; i < counted.length; i++) {
      if (counted[i].home === result.home && counted[i].away === result.away) {
        counted[i] = result;
        replaced = true;
      }
    }
    if (!replaced) {
      counted.push(result);
    }
  }
  return counted;
}

function emptyRow(team: string): Row {
  return { team, played: 0, won: 0, drawn: 0, lost: 0, goalsFor: 0, goalsAgainst: 0, points: 0 };
}

function addMatch(row: Row, scored: number, conceded: number): Row {
  const won = scored > conceded ? 1 : 0;
  const drawn = scored === conceded ? 1 : 0;
  return {
    team: row.team,
    played: row.played + 1,
    won: row.won + won,
    drawn: row.drawn + drawn,
    lost: row.lost + (1 - won - drawn),
    goalsFor: row.goalsFor + scored,
    goalsAgainst: row.goalsAgainst + conceded,
    points: row.points + won * 3 + drawn,
  };
}

// One row per team, in the order of `teams`, from the given results.
export function rowsFor(teams: string[], results: MatchResult[]): Row[] {
  return teams.map((team) => {
    let row = emptyRow(team);
    for (const result of results) {
      if (result.home === team) {
        row = addMatch(row, result.homeGoals, result.awayGoals);
      } else if (result.away === team) {
        row = addMatch(row, result.awayGoals, result.homeGoals);
      }
    }
    return row;
  });
}

function goalDifference(row: Row): number {
  return row.goalsFor - row.goalsAgainst;
}

// Negative when a comes before b by rules 5a to 5c, 0 when they are level.
function compareOverall(a: Row, b: Row): number {
  if (a.points !== b.points) {
    return b.points - a.points;
  }
  if (goalDifference(a) !== goalDifference(b)) {
    return goalDifference(b) - goalDifference(a);
  }
  return b.goalsFor - a.goalsFor;
}

function compareNames(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

// Orders one group of level teams by rules 5d and 5e.
function orderGroup(group: Row[], results: MatchResult[]): Row[] {
  const names = group.map((row) => row.team);
  const among = results.filter((result) => contains(names, result.home) && contains(names, result.away));
  const mini = rowsFor(names, among);
  const pointsOf = (team: string): number => {
    for (const row of mini) {
      if (row.team === team) {
        return row.points;
      }
    }
    return 0;
  };
  return [...group].sort((a, b) => {
    const pa = pointsOf(a.team);
    const pb = pointsOf(b.team);
    return pa !== pb ? pb - pa : compareNames(a.team, b.team);
  });
}

export function table(teams: string[], results: MatchResult[]): Row[] {
  const counted = countedResults(teams, results);
  const rows = rowsFor(teams, counted).sort((a, b) => {
    const overall = compareOverall(a, b);
    return overall !== 0 ? overall : compareNames(a.team, b.team);
  });
  const ordered: Row[] = [];
  let start = 0;
  while (start < rows.length) {
    let end = start + 1;
    while (end < rows.length && compareOverall(rows[start], rows[end]) === 0) {
      end += 1;
    }
    const group = rows.slice(start, end);
    for (const row of group.length > 1 ? orderGroup(group, counted) : group) {
      ordered.push(row);
    }
    start = end;
  }
  return ordered;
}

export function renderTable(rows: Row[]): string[] {
  return rows.map((row, index) =>
    `${index + 1}. ${row.team} P${row.played} W${row.won} D${row.drawn} L${row.lost} ` +
    `${row.goalsFor}:${row.goalsAgainst} ${row.points}pts`);
}
