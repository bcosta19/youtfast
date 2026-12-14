/// Serialize account mutations without holding up unrelated commands. Session
/// changes wait for the tail before replacing the authenticated client.
#[derive(Default)]
pub(super) struct AccountWrites {
    tail: Option<tokio::task::JoinHandle<()>>,
}

impl AccountWrites {
    pub(super) fn push(&mut self, task: impl Future<Output = ()> + Send + 'static) {
        let previous = self.tail.take();
        self.tail = Some(tokio::spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            task.await;
        }));
    }

    pub(super) async fn wait(&mut self) {
        if let Some(tail) = self.tail.take() {
            let _ = tail.await;
        }
    }
}

pub(super) async fn dispatch(ordered: bool, task: impl Future<Output = ()> + Send + 'static) {
    if ordered {
        task.await;
    } else {
        tokio::spawn(task);
    }
}
