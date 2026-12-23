<?php

namespace Fixture;

use Symfony\Component\EventDispatcher\EventDispatcherInterface;
use Symfony\Component\EventDispatcher\EventSubscriberInterface;

class SentEvent {}

final class ResentEvent extends SentEvent {}

final class DroppedEvent {}

final class EventClassListener implements EventSubscriberInterface
{
    public static function getSubscribedEvents(): array
    {
        return [
            'fixture.sent' => 'onSent',
            'fixture.dropped' => 'onDropped',
            DroppedEvent::class => 'onDropped',
        ];
    }

    public function send(EventDispatcherInterface $dispatcher): void
    {
        $dispatcher->dispatch(new ResentEvent(), 'fixture.sent');
    }

    public function onSent(SentEvent $event): void {}

    public function onDropped(DroppedEvent $event): void {}
}
