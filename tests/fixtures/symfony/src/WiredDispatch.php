<?php

namespace Fixture;

use Symfony\Component\EventDispatcher\EventDispatcherInterface;

final class WiredDispatch
{
    public function __construct(
        private readonly EventDispatcherInterface $default,
        private readonly EventDispatcherInterface $separate,
    ) {}

    public function direct(): void
    {
        $this->default->dispatch(new Event(), 'fixture.named');
        $dispatcher = $this->separate;
        $dispatcher->dispatch(new Event(), 'fixture.named');
        $this->separate->dispatch(new Event(), 'fixture.separate');
    }

    public function throughWrapper(): void
    {
        $this->dispatchNamed('named');
    }

    private function dispatchNamed(string $name): void
    {
        $event = new Event($name);
        $this->separate->dispatch($event, $event->key());
        $this->default->dispatch($event, $event->key());
    }
}
