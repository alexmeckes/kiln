//! A physics step has to finish whatever the other workers of its pool are doing.
//!
//! The step hands its deferred BVH pass to the pool and collects it later. Rayon does not promise to wake another
//! worker for a job that a worker spawns; it expects the spawning worker to get to it. And a worker that only waits
//! cannot take part in the broadcast of another world on the same pool. Either way a blocked step can wait forever.
use rapier3d::prelude::*;
use rapier3d::rayon::{ThreadPool, ThreadPoolBuilder};
use std::sync::{Arc, mpsc};
use std::time::Duration;

fn world(pool: &Arc<ThreadPool>) -> PhysicsWorld {
    let mut world = PhysicsWorld::new();
    world.set_thread_pool(Some(pool.clone()));
    world
}

#[test]
fn a_step_finishes_while_every_other_worker_is_busy() {
    let pool = Arc::new(ThreadPoolBuilder::new().num_threads(2).build().unwrap());
    let (busy, is_busy) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    pool.spawn(move || {
        busy.send(()).unwrap();
        let _ = released.recv();
    });
    is_busy.recv().unwrap();

    let (done, is_done) = mpsc::channel();
    std::thread::spawn(move || {
        let mut world = world(&pool);
        world.insert(
            RigidBodyBuilder::fixed(),
            ColliderBuilder::cuboid(20.0, 0.5, 20.0),
        );
        // Few enough pairs that the narrow phase needs no broadcast, which would wait for the busy worker.
        for i in 0..12 {
            world.insert(
                RigidBodyBuilder::dynamic()
                    .translation(Vector::new(i as f32, 1.0 + i as f32 * 0.3, 0.0))
                    .can_sleep(false),
                ColliderBuilder::ball(0.4),
            );
        }
        for _ in 0..60 {
            world.step();
        }
        done.send(()).unwrap();
    });
    is_done
        .recv_timeout(Duration::from_secs(20))
        .expect("the step waited for a worker that was not free");
    drop(release);
}

/// A level large enough (over 2048 leaves) that its BVH pass runs in parallel, with bodies flying over it.
fn level(pool: &Arc<ThreadPool>) -> PhysicsWorld {
    let mut world = world(pool);
    for i in 0..6000 {
        let (x, z) = ((i % 78) as f32 * 2.0, (i / 78) as f32 * 2.0);
        world.insert(
            RigidBodyBuilder::fixed().translation(Vector::new(x, -5.0, z)),
            ColliderBuilder::cuboid(0.5, 0.5, 0.5),
        );
        if i % 12 == 0 {
            world.insert(
                RigidBodyBuilder::dynamic()
                    .translation(Vector::new(x, 5.0, z))
                    .gravity_scale(0.0)
                    .linvel(Vector::new(0.0, 8.0, 0.0))
                    .can_sleep(false),
                ColliderBuilder::ball(0.4),
            );
        }
    }
    world
}

/// Enough touching pairs (over 64) that every step broadcasts to the whole pool.
fn crowd(pool: &Arc<ThreadPool>) -> PhysicsWorld {
    let mut world = world(pool);
    world.insert(
        RigidBodyBuilder::fixed(),
        ColliderBuilder::cuboid(500.0, 0.5, 500.0),
    );
    for i in 0..200 {
        world.insert(
            RigidBodyBuilder::dynamic()
                .translation(Vector::new(
                    (i % 15) as f32 * 0.95,
                    0.95,
                    (i / 15) as f32 * 0.95,
                ))
                .can_sleep(false),
            ColliderBuilder::ball(0.45),
        );
    }
    world
}

#[test]
fn worlds_that_share_a_pool_all_finish() {
    let pool = Arc::new(ThreadPoolBuilder::new().num_threads(12).build().unwrap());
    let (done, is_done) = mpsc::channel();
    for i in 0..6 {
        let (pool, done) = (pool.clone(), done.clone());
        std::thread::spawn(move || {
            let mut world = if i % 2 == 0 {
                level(&pool)
            } else {
                crowd(&pool)
            };
            for _ in 0..200 {
                world.step();
            }
            done.send(()).unwrap();
        });
    }
    for _ in 0..6 {
        is_done
            .recv_timeout(Duration::from_secs(60))
            .expect("two worlds waited for each other");
    }
}
