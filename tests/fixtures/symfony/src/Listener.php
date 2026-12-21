<?php

namespace Fixture;

use Symfony\Component\EventDispatcher\EventSubscriberInterface;

final class Listener implements EventSubscriberInterface
{
    public static function getSubscribedEvents(): array
    {
        return ['fixture.named' => ['onEvent', 11]];
    }

    public function onEvent(): void {}
}
