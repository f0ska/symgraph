<?php

namespace Fixture;

use Symfony\Component\EventDispatcher\EventDispatcherInterface;

final class ConflictingDispatch
{
    public function __construct(private readonly EventDispatcherInterface $dispatcher) {}

    public function dispatch(): void
    {
        $this->dispatcher->dispatch(new Event(), 'fixture.conflict');
    }
}
