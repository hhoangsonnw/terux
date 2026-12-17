use super::close::{ClosePolicy, CloseTarget};
use super::persistence::{BootOptions, boot_workspace, load_workspace, save_workspace};
use super::*;

const NOW: f64 = 42.0;

fn setup_workspace(tab_count: usize) -> (Workspace, SpaceId, Vec<TabId>) {
    let mut ws = Workspace::new();
    let first = ws
        .apply(
            WorkspaceCommand::CreateSpace {
                name: "Work".to_owned(),
                root: Some("/repo".to_owned()),
                env: WorkspaceEnv::Local,
                project_id: None,
            },
            NOW,
        )
        .unwrap()
        .unwrap();
    let space_id = ws.active_id().unwrap().to_owned();
    let mut ids = vec![first];
    for i in 1..tab_count {
        let id = ws
            .apply(
                WorkspaceCommand::OpenTab {
                    space_id: space_id.clone(),
                    tab: OpenTab::Editor {
                        path: format!("/repo/file_{i}.rs"),
                        pin: true,
                    },
                    activate: true,
                },
                NOW,
            )
            .unwrap()
            .unwrap();
        ids.push(id);
    }
    (ws, space_id, ids)
}

#[test]
fn row_counts_match_balanced_grid_progression() {
    let expected: &[(usize, &[usize])] = &[
        (1, &[1]),
        (2, &[2]),
        (3, &[2, 1]),
        (4, &[2, 2]),
        (5, &[3, 2]),
        (6, &[3, 3]),
        (7, &[4, 3]),
        (8, &[4, 4]),
        (9, &[3, 3, 3]),
        (10, &[4, 3, 3]),
        (11, &[4, 4, 3]),
        (12, &[4, 4, 4]),
    ];
    for &(count, rows) in expected {
        assert_eq!(row_counts(count), rows, "mismatch for {count} tabs");
        let (r, c) = TabGroup::equal_layout(count);
        assert_eq!(r.len(), rows.len());
        assert!((r.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        for (col_ratios, &cols) in c.iter().zip(rows) {
            assert_eq!(col_ratios.len(), cols);
            assert!((col_ratios.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        }
    }
}

#[test]
fn grouping_tabs_creates_group_enforces_max_12_and_dissolves_cleanly() {
    let (mut ws, space_id, ids) = setup_workspace(14);
    ws.apply(
        WorkspaceCommand::GroupTabs {
            tab_id: ids[1],
            target_tab_id: ids[0],
        },
        NOW,
    )
    .unwrap();
    let view = ws.space_view(&space_id).unwrap();
    assert_eq!(view.groups.len(), 1);
    let group_id = view.groups[0].id.clone();
    assert_eq!(view.groups[0].tab_ids, vec![ids[0], ids[1]]);
    assert_eq!(view.groups[0].row_ratios, vec![1.0]);
    assert_eq!(view.groups[0].col_ratios, vec![vec![0.5, 0.5]]);

    for &id in &ids[2..12] {
        ws.apply(
            WorkspaceCommand::AddTabToGroup {
                tab_id: id,
                group_id: group_id.clone(),
            },
            NOW,
        )
        .unwrap();
    }
    assert_eq!(
        ws.space_view(&space_id).unwrap().groups[0].tab_ids.len(),
        12
    );

    let err = ws
        .apply(
            WorkspaceCommand::AddTabToGroup {
                tab_id: ids[12],
                group_id: group_id.clone(),
            },
            NOW,
        )
        .unwrap_err();
    assert_eq!(err, WorkspaceError::GroupFull);

    let err2 = ws
        .apply(
            WorkspaceCommand::GroupTabs {
                tab_id: ids[13],
                target_tab_id: ids[0],
            },
            NOW,
        )
        .unwrap_err();
    assert_eq!(err2, WorkspaceError::GroupFull);

    // Ungroup down to 2, then 1 -> auto-dissolves.
    for &id in &ids[2..12] {
        ws.apply(WorkspaceCommand::UngroupTab { tab_id: id }, NOW)
            .unwrap();
    }
    assert_eq!(ws.space_view(&space_id).unwrap().groups[0].tab_ids.len(), 2);
    ws.apply(WorkspaceCommand::UngroupTab { tab_id: ids[1] }, NOW)
        .unwrap();
    assert!(ws.space_view(&space_id).unwrap().groups.is_empty());
}

#[test]
fn resize_reset_rename_collapse_and_persist_roundtrip() {
    let (mut ws, space_id, ids) = setup_workspace(5);
    ws.apply(
        WorkspaceCommand::GroupTabs {
            tab_id: ids[1],
            target_tab_id: ids[0],
        },
        NOW,
    )
    .unwrap();
    let group_id = ws.space_view(&space_id).unwrap().groups[0].id.clone();
    for &id in &ids[2..5] {
        ws.apply(
            WorkspaceCommand::AddTabToGroup {
                tab_id: id,
                group_id: group_id.clone(),
            },
            NOW,
        )
        .unwrap();
    }
    ws.apply(
        WorkspaceCommand::RenameTabGroup {
            group_id: group_id.clone(),
            name: "Review".to_owned(),
        },
        NOW,
    )
    .unwrap();
    ws.apply(
        WorkspaceCommand::SetTabGroupColor {
            group_id: group_id.clone(),
            color: Some(3),
        },
        NOW,
    )
    .unwrap();
    ws.apply(
        WorkspaceCommand::ResizeTabGroup {
            group_id: group_id.clone(),
            row_ratios: vec![0.7, 0.3],
            col_ratios: vec![vec![0.5, 0.25, 0.25], vec![0.6, 0.4]],
        },
        NOW,
    )
    .unwrap();

    let saved = save_workspace(&ws).unwrap();
    let mut restored = load_workspace(&saved).unwrap();
    boot_workspace(&mut restored, BootOptions::default()).unwrap();
    let restored_space = restored.space_view(&space_id).unwrap();
    assert_eq!(restored_space.groups.len(), 1);
    let g = &restored_space.groups[0];
    assert_eq!(g.name, "Review");
    assert_eq!(g.color, Some(3));
    assert_eq!(g.tab_ids.len(), 5);
    assert!((g.row_ratios[0] - 0.7).abs() < 1e-6);
    assert!((g.col_ratios[1][0] - 0.6).abs() < 1e-6);
    // All tabs in the active uncollapsed group should be woken up on boot.
    assert!(restored_space.tabs.iter().all(|tab| !tab.cold));

    // Resetting restores equal ratios (2 rows: [0.5, 0.5], cols [3, 2]).
    restored
        .apply(
            WorkspaceCommand::ResetTabGroupLayout {
                group_id: g.id.clone(),
            },
            NOW,
        )
        .unwrap();
    let after_reset = &restored.space_view(&space_id).unwrap().groups[0];
    assert!((after_reset.row_ratios[0] - 0.5).abs() < 1e-9);
    assert!((after_reset.col_ratios[0][0] - (1.0 / 3.0)).abs() < 1e-9);
}

#[test]
fn closing_or_moving_tab_prunes_group() {
    let (mut ws, space_id, ids) = setup_workspace(3);
    ws.apply(
        WorkspaceCommand::GroupTabs {
            tab_id: ids[1],
            target_tab_id: ids[0],
        },
        NOW,
    )
    .unwrap();
    let group_id = ws.space_view(&space_id).unwrap().groups[0].id.clone();
    ws.apply(
        WorkspaceCommand::AddTabToGroup {
            tab_id: ids[2],
            group_id,
        },
        NOW,
    )
    .unwrap();

    // Closing 1 tab from a 3-tab group keeps a 2-tab group with reset ratios.
    let policy = ClosePolicy {
        confirm_running_terminal: false,
    };
    let plan = ws
        .close_plan(CloseTarget::Tab { tab_id: ids[2] }, policy, |_| false)
        .unwrap();
    ws.apply_close(plan, policy, |_| false).unwrap();
    let g = &ws.space_view(&space_id).unwrap().groups[0];
    assert_eq!(g.tab_ids, vec![ids[0], ids[1]]);
    assert_eq!(g.row_ratios, vec![1.0]);
    assert_eq!(g.col_ratios, vec![vec![0.5, 0.5]]);

    // Closing another dissolves the 1-tab group cleanly.
    let plan2 = ws
        .close_plan(CloseTarget::Tab { tab_id: ids[1] }, policy, |_| false)
        .unwrap();
    ws.apply_close(plan2, policy, |_| false).unwrap();
    assert!(ws.space_view(&space_id).unwrap().groups.is_empty());
}
